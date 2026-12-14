import AppKit
import AVFoundation
import ScreenCaptureKit

final class ScreenFixture: NSObject, SCContentSharingPickerObserver, SCRecordingOutputDelegate, SCStreamDelegate {
    private static let toneFixtureBundle = "dev.localmeet.tone-fixture"
    private let picker = SCContentSharingPicker.shared
    private let captureSeconds: Double
    private let outputURL: URL
    private let desktopSession: Bool
    private let isolateToneFixture: Bool
    private let systemAudio: Bool
    private let segments: LiveSegmentWriter?
    private let timing: CaptureTiming?
    private let traceQueue = DispatchQueue(label: "dev.localmeet.screencapture.trace")
    private let mediaTypes: [AVMediaType]
    private let devices: DeviceFixture?
    private var stream: SCStream?
    private var output: SCRecordingOutput?
    private var started = false
    private var stopping = false

    init(outputURL: URL, mediaTypes: [AVMediaType], saveDevices: Bool, captureSeconds: Double, segments: LiveSegmentWriter?, desktopSession: Bool = false, systemAudio: Bool = true, cameraDevice: String? = nil, microphoneDevice: String? = nil, isolateToneFixture: Bool = false) {
        self.captureSeconds = captureSeconds
        self.outputURL = outputURL
        self.mediaTypes = mediaTypes
        self.desktopSession = desktopSession
        self.isolateToneFixture = isolateToneFixture
        self.systemAudio = systemAudio
        self.segments = segments
        let timing = saveDevices || segments != nil ? CaptureTiming() : nil
        timing?.segmentWriter = segments
        self.timing = timing
        devices = mediaTypes.isEmpty ? nil : DeviceFixture(
            mediaTypes: mediaTypes,
            trackDirectory: saveDevices ? outputURL.deletingLastPathComponent() : nil,
            timing: timing, segments: segments, cameraDevice: cameraDevice, microphoneDevice: microphoneDevice
        )
    }

    func run() -> Never {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        app.activate(ignoringOtherApps: true)
        Task { @MainActor in
            do {
                try await self.devices?.authorize()
                self.presentPicker()
            } catch {
                self.finish("Device permission check failed: \(error)", code: 5)
            }
        }
        if desktopSession {
            DispatchQueue.global().async {
                while let line = readLine() {
                    if line == "stop" { break }
                    if line == "pause" { self.segments?.pause(); continue }
                    if line == "resume" { self.segments?.resume(); continue }
                    if line.hasPrefix("marker\t"),
                       let bytes = String(line.dropFirst(7)).data(using: .utf8),
                       let label = try? JSONDecoder().decode(String.self, from: bytes) {
                        self.segments?.mark(label: label)
                    }
                }
                DispatchQueue.main.async { self.stopDesktopSession() }
            }
        } else {
            DispatchQueue.main.asyncAfter(deadline: .now() + max(75, captureSeconds + 50)) {
                self.finish("Capture probe timed out.", code: 3)
            }
        }
        app.run()
        exit(1)
    }

    private func presentPicker() {
        if desktopSession && !isolateToneFixture {
            var configuration = SCContentSharingPickerConfiguration()
            configuration.allowedPickerModes = [.singleWindow, .singleDisplay]
            configuration.allowsChangingSelectedContent = false
            picker.defaultConfiguration = configuration
        } else if !mediaTypes.isEmpty {
            var configuration = SCContentSharingPickerConfiguration()
            configuration.allowedPickerModes = [.singleWindow]
            configuration.allowsChangingSelectedContent = false
            configuration.excludedBundleIDs = NSWorkspace.shared.runningApplications
                .compactMap(\.bundleIdentifier)
                .filter { $0 != Self.toneFixtureBundle }
            picker.defaultConfiguration = configuration
        }
        picker.add(self)
        picker.isActive = true
        picker.present()
        if !desktopSession {
            DispatchQueue.main.asyncAfter(deadline: .now() + 30) {
                guard !self.started else { return }
                self.finish("No source was selected within 30 seconds.", code: 3)
            }
        }
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        DispatchQueue.main.async { self.finish("Source selection cancelled.", code: 3) }
    }

    func contentSharingPickerStartDidFailWithError(_ error: Error) {
        DispatchQueue.main.async { self.finish("Picker failed: \(error)", code: 4) }
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        DispatchQueue.main.async {
            guard self.stream == nil else { return }
            if #available(macOS 15.2, *), !self.desktopSession || self.isolateToneFixture {
                let windowOwners = filter.includedWindows.compactMap { $0.owningApplication?.bundleIdentifier }
                let applicationIDs = filter.includedApplications.map(\.bundleIdentifier)
                let source = "Picker style: \(filter.style.rawValue), owners: \(Set(windowOwners + applicationIDs).sorted())"
                FileHandle.standardOutput.write(Data((source + "\n").utf8))
                if !self.mediaTypes.isEmpty && Set(windowOwners) != [Self.toneFixtureBundle] {
                    self.finish("The isolation test requires the LocalMeet Tone Fixture window.", code: 6)
                }
            }
            let config = SCStreamConfiguration()
            config.width = 1280
            config.height = 720
            config.minimumFrameInterval = CMTime(value: 1, timescale: !self.desktopSession && self.captureSeconds >= 12 ? 60 : 30)
            config.capturesAudio = self.systemAudio
            config.captureMicrophone = false
            let capture = SCStream(filter: filter, configuration: config, delegate: self)
            self.stream = capture
            do {
                if let timing = self.timing {
                    try capture.addStreamOutput(timing, type: .screen, sampleHandlerQueue: self.traceQueue)
                    if self.systemAudio { try capture.addStreamOutput(timing, type: .audio, sampleHandlerQueue: self.traceQueue) }
                }
                if !self.desktopSession {
                    let recordingConfig = SCRecordingOutputConfiguration()
                    recordingConfig.outputURL = self.outputURL
                    let recording = SCRecordingOutput(configuration: recordingConfig, delegate: self)
                    try capture.addRecordingOutput(recording)
                    self.output = recording
                }
                if let devices = self.devices {
                    devices.prepare { result in
                        DispatchQueue.main.async {
                            switch result {
                            case .success: self.startScreen(capture)
                            case let .failure(error): self.finish("Device preparation failed: \(error)", code: 5)
                            }
                        }
                    }
                } else {
                    self.startScreen(capture)
                }
            } catch {
                self.finish("Could not attach recording output: \(error)", code: 4)
            }
        }
    }

    private func startScreen(_ capture: SCStream) {
        capture.startCapture { error in
            DispatchQueue.main.async {
                if let error {
                    self.finish("Capture failed: \(error)", code: 4)
                } else if self.desktopSession {
                    self.captureStarted()
                }
            }
        }
        if !desktopSession {
            DispatchQueue.main.asyncAfter(deadline: .now() + captureSeconds + 10) {
                self.finish("Recording did not finalize before its deadline.", code: 4)
            }
        }
    }

    private func stopDesktopSession() {
        guard !stopping else { return }
        stopping = true
        segments?.disableLiveHealthMonitor()
        guard started, let stream else { finish("Recording cancelled before capture started.", code: 3) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) {
            self.finish("Recording stop timed out. Published groups are available for recovery.", code: 4)
        }
        stream.stopCapture { error in
            DispatchQueue.main.async {
                if let error {
                    self.finish("Capture stop failed: \(error)", code: 4)
                }
                self.captureFinished()
            }
        }
    }

    private func captureStarted() {
        started = true
        if desktopSession {
            segments?.enableLiveHealthMonitor { [weak self] in
                DispatchQueue.main.async { self?.stopDesktopSession() }
            }
        }
        segments?.begin()
        devices?.beginRecording()
        if desktopSession {
            FileHandle.standardOutput.write(Data("LOCALMEET recording\n".utf8))
        } else {
            DispatchQueue.main.asyncAfter(deadline: .now() + captureSeconds) {
                self.stream?.stopCapture { error in
                    if let error {
                        DispatchQueue.main.async { self.finish("Capture stop failed: \(error)", code: 4) }
                    }
                }
            }
        }
    }

    func recordingOutputDidStartRecording(_ recordingOutput: SCRecordingOutput) {
        DispatchQueue.main.async { self.captureStarted() }
    }

    func recordingOutputDidFinishRecording(_ recordingOutput: SCRecordingOutput) {
        DispatchQueue.main.async { self.captureFinished() }
    }

    private func captureFinished() {
        guard let devices = self.devices else {
            finishSegments(message: desktopSession ? "Screen capture stopped." : "Saved \(outputURL.path)")
            return
        }
        devices.stop { cameraCount, microphoneCount, overlap, tracks in
            DispatchQueue.main.async {
                let summary = "Camera frames: \(cameraCount), mic buffers: \(microphoneCount), shared device PTS interval: \(overlap) s"
                let cameraOK = !self.mediaTypes.contains(.video) || cameraCount > 0
                let microphoneOK = !self.mediaTypes.contains(.audio) || microphoneCount > 0
                let overlapOK = self.mediaTypes.count < 2 || overlap > 0
                guard cameraOK, microphoneOK, overlapOK else {
                    self.finish(summary, code: 5)
                }
                switch tracks {
                case let .success(details):
                    do {
                        try self.timing?.save(to: self.outputURL.deletingLastPathComponent().appendingPathComponent("timing.json"))
                    } catch {
                        self.finish("Could not save clock trace: \(error)", code: 5)
                    }
                    let message = (self.desktopSession ? [summary] : ["Saved \(self.outputURL.path)", summary] + details).joined(separator: "\n")
                    self.finishSegments(message: message)
                case let .failure(error):
                    self.finish("Device file finalization failed: \(error)", code: 5)
                }
            }
        }
    }


    private func finishSegments(message: String) {
        guard let segments = self.segments else { finish(message, code: 0) }
        traceQueue.async {
            segments.stop { result in
                DispatchQueue.main.async {
                    switch result {
                    case let .success(count):
                        self.finish(message + "\nPublished \(count) complete live segment groups", code: 0)
                    case let .failure(error):
                        self.finish("Live segment writer failed: \(error)", code: 8)
                    }
                }
            }
        }
    }


    func recordingOutput(_ recordingOutput: SCRecordingOutput, didFailWithError error: Error) {
        DispatchQueue.main.async { self.finish("Recording failed: \(error)", code: 4) }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        DispatchQueue.main.async { self.finish("Stream stopped: \(error)", code: 4) }
    }

    private func finish(_ message: String, code: Int32) -> Never {
        picker.remove(self)
        picker.isActive = false
        let destination = code == 0 ? FileHandle.standardOutput : FileHandle.standardError
        destination.write(Data((message + "\n").utf8))
        exit(code)
    }
}
