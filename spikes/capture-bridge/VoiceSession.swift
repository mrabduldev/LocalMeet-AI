import AppKit
import AVFoundation

/// Desktop recording without screen or window capture: microphone and/or camera through
/// AVFoundation and optional system audio through a Core Audio process tap. Same stdin
/// control protocol, segment writer, watchdog and stdout events as the screen session.
final class VoiceSession {
    private let segments: LiveSegmentWriter
    private let timing = CaptureTiming()
    private let devices: DeviceFixture?
    private let tap: SystemAudioTap?
    private let mediaTypes: [AVMediaType]
    private var started = false
    private var stopping = false
    private var userPaused = false
    private var sleepPaused = false

    init(segments: LiveSegmentWriter, mediaTypes: [AVMediaType], systemAudio: Bool,
         cameraDevice: String?, microphoneDevice: String?) {
        self.segments = segments
        self.mediaTypes = mediaTypes
        timing.segmentWriter = segments
        devices = mediaTypes.isEmpty ? nil : DeviceFixture(mediaTypes: mediaTypes, trackDirectory: nil, timing: timing,
                                                           segments: segments, cameraDevice: cameraDevice,
                                                           microphoneDevice: microphoneDevice)
        tap = systemAudio ? SystemAudioTap(segments: segments, timing: timing) : nil
    }

    func run() -> Never {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        Task { @MainActor in
            do {
                try await self.devices?.authorize()
            } catch {
                self.finish("Device permission check failed: \(error)", code: 5)
            }
            self.prepare()
        }
        DispatchQueue.global().async {
            while let line = readLine() {
                if line == "stop" { break }
                if line == "pause" {
                    DispatchQueue.main.sync { self.userPaused = true; self.sleepPaused = false }
                    self.tap?.coverSilenceBeforeBoundary(); self.segments.pause(); continue
                }
                if line == "resume" { DispatchQueue.main.sync { self.userPaused = false }; self.segments.resume(); continue }
                if line.hasPrefix("marker\t"),
                   let bytes = String(line.dropFirst(7)).data(using: .utf8),
                   let label = try? JSONDecoder().decode(String.self, from: bytes) {
                    self.segments.mark(label: label)
                }
            }
            DispatchQueue.main.async { self.stop() }
        }
        app.run()
        exit(1)
    }

    private func prepare() {
        let startTap = {
            do {
                try self.tap?.start()
                self.captureStarted()
            } catch {
                self.tap?.stop()
                self.finish("System audio could not start: \(error)", code: 4)
            }
        }
        guard let devices else { return startTap() }
        devices.prepare { result in
            DispatchQueue.main.async {
                switch result {
                case .success: startTap()
                case let .failure(error): self.finish("Device preparation failed: \(error)", code: 5)
                }
            }
        }
    }

    private func captureStarted() {
        guard !stopping else { finish("Recording cancelled before capture started.", code: 3) }
        started = true
        segments.enableLiveHealthMonitor { [weak self] in
            DispatchQueue.main.async { self?.stop() }
        }
        segments.begin()
        devices?.onMicrophoneLost = { [weak self] name in
            let notice = name.map { "Headset microphone disconnected — now recording with \($0)." }
                ?? "Microphone disconnected — recording continues without it."
            FileHandle.standardOutput.write(Data("LOCALMEET notice \(notice)\n".utf8))
            self?.segments.mark(label: name.map { "Microphone disconnected — switched to \($0)" }
                                ?? "Microphone disconnected — recording continued without it")
        }
        devices?.beginRecording()
        observeSleep()
        tap?.beginRecording()
        FileHandle.standardOutput.write(Data("LOCALMEET recording\n".utf8))
    }

    /// Sleep pauses the recording (marked, so the gap is visible) and wake resumes it, unless the user had paused.
    private func observeSleep() {
        let center = NSWorkspace.shared.notificationCenter
        center.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) { [weak self] _ in
            guard let self, self.started, !self.stopping, !self.userPaused, !self.sleepPaused else { return }
            self.sleepPaused = true
            self.devices?.holdMicrophoneWatchdog(true)
            self.segments.mark(label: "Mac went to sleep — recording paused")
            self.tap?.coverSilenceBeforeBoundary()
            self.segments.pause()
        }
        center.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak self] _ in
            guard let self, self.sleepPaused, !self.stopping else { return }
            self.sleepPaused = false
            self.devices?.restartIfStopped()
            self.devices?.holdMicrophoneWatchdog(false)
            self.segments.resume()
            self.segments.mark(label: "Mac woke — recording resumed")
        }
    }

    private func stop() {
        guard !stopping else { return }
        stopping = true
        segments.disableLiveHealthMonitor()
        guard started else { finish("Recording cancelled before capture started.", code: 3) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) {
            self.finish("Recording stop timed out. Published groups are available for recovery.", code: 4)
        }
        tap?.stop()
        let tapSummary = tap.map { "System audio buffers: \($0.counts.buffers), missing host time: \($0.counts.missingHostTime)" }
        guard let devices else { return finishSegments([tapSummary].compactMap { $0 }.joined(separator: "\n")) }
        devices.stop { cameraCount, microphoneCount, _, tracks in
            DispatchQueue.main.async {
                let summary = (["Camera frames: \(cameraCount), mic buffers: \(microphoneCount)"] + [tapSummary].compactMap { $0 })
                    .joined(separator: "\n")
                guard !self.mediaTypes.contains(.video) || cameraCount > 0,
                      !self.mediaTypes.contains(.audio) || microphoneCount > 0 else { self.finish(summary, code: 5) }
                if case let .failure(error) = tracks { self.finish("Device file finalization failed: \(error)", code: 5) }
                self.finishSegments(summary)
            }
        }
    }

    private func finishSegments(_ message: String) {
        segments.stop { result in
            DispatchQueue.main.async {
                switch result {
                case let .success(count): self.finish(message + "\nPublished \(count) complete live segment groups", code: 0)
                case let .failure(error): self.finish("Live segment writer failed: \(error)", code: 8)
                }
            }
        }
    }

    private func finish(_ message: String, code: Int32) -> Never {
        if let tap { FileHandle.standardError.write(Data(("LOCALMEET tap " + tap.diagnostics + "\n").utf8)) }
        tap?.stop()
        (code == 0 ? FileHandle.standardOutput : FileHandle.standardError).write(Data((message + "\n").utf8))
        exit(code)
    }
}
