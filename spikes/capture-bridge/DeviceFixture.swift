import AVFoundation
import Foundation

enum DeviceFixtureError: Error {
    case permissionDenied(AVMediaType)
    case unavailable(AVMediaType)
    case incompatible(AVMediaType)
}

final class DeviceFixture: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, AVCaptureAudioDataOutputSampleBufferDelegate {
    private let segments: LiveSegmentWriter?
    private let timing: CaptureTiming?
    private let trackDirectory: URL?
    private var tracks: [AVMediaType: FixtureTrack] = [:]
    private var writerError: Error?
    private let mediaTypes: [AVMediaType]
    private let cameraDevice: String?
    private let microphoneDevice: String?
    private let session = AVCaptureSession()
    private let sessionQueue = DispatchQueue(label: "dev.localmeet.devices.session")
    private let samplesQueue = DispatchQueue(label: "dev.localmeet.devices.samples")
    private let videoOutput = AVCaptureVideoDataOutput()
    private let audioOutput = AVCaptureAudioDataOutput()
    private var acceptingSamples = false
    private var cameraCount = 0
    private var microphoneCount = 0
    private var cameraRange: ClosedRange<Double>?
    private var microphoneRange: ClosedRange<Double>?
    /// Microphone loss (unplugged, Bluetooth headset off): switch to the Mac's own microphone, converted
    /// to the original track format, with silence covering the switch, so the recording keeps going.
    /// Times are kept in host time because the lost device's clock disappears with it.
    private var micFormat: CMAudioFormatDescription?
    private var micEndHost: CMTime?
    private var micLost = false
    private var fallbackConverter: AVAudioConverter?
    private var silenceTimer: DispatchSourceTimer?
    private var fallbackSwitchInProgress = false
    private var fallbackRetryAfter = 0.0
    private static let fallbackStartupGraceSeconds = 1.0
    /// macOS takes ~5 s to report a Bluetooth headset gone; switch as soon as its samples stop instead.
    private static let stallSeconds = 0.5
    private var lastMicArrival = ProcessInfo.processInfo.systemUptime
    private var watchdogHeld = false
    /// A switched-off Bluetooth headset keeps delivering exact digital silence for ~5 s before macOS drops it.
    /// Real microphones always carry some noise, so 0.5 s of exact zeros (after real signal) means it is gone.
    private var bluetoothMic = false
    private var builtInMic = false
    private var retriedSilentMic = false
    private var heardSignal = false
    private var zeroSince: Double?
    /// The replacement microphone must deliver real signal; if it goes silent or stops, switch again.
    private var lastFallbackSignal = 0.0
    private var fallbackWatchdog: DispatchSourceTimer?
    private var fallbackSamples = 0
    private var fallbackSilent = 0
    private var fallbackRecoveries = 0
    private var sessionEvents: [String] = []
    private var stallWatchdog: DispatchSourceTimer?
    private var observers: [NSObjectProtocol] = []
    var onMicrophoneLost: ((String?) -> Void)?

    init(mediaTypes: [AVMediaType], trackDirectory: URL?, timing: CaptureTiming?, segments: LiveSegmentWriter?, cameraDevice: String? = nil, microphoneDevice: String? = nil) {
        self.segments = segments
        self.timing = timing
        self.trackDirectory = trackDirectory
        self.mediaTypes = mediaTypes
        self.cameraDevice = cameraDevice
        self.microphoneDevice = microphoneDevice
    }

    func authorize() async throws {
        for mediaType in mediaTypes {
            let granted = await AVCaptureDevice.requestAccess(for: mediaType)
            guard granted else { throw DeviceFixtureError.permissionDenied(mediaType) }
        }
    }

    func prepare(completion: @escaping (Result<Void, Error>) -> Void) {
        sessionQueue.async {
            completion(Result {
                try self.configure()
                self.session.startRunning()
            })
        }
    }

    func beginRecording() {
        samplesQueue.async { self.acceptingSamples = true }
        guard mediaTypes.contains(.audio) else { return }
        let center = NotificationCenter.default
        let lost: (Notification) -> Void = { [weak self] note in
            guard let self else { return }
            if note.name == AVCaptureDevice.wasDisconnectedNotification {
                guard let device = note.object as? AVCaptureDevice, device.hasMediaType(.audio),
                      self.session.inputs.contains(where: { ($0 as? AVCaptureDeviceInput)?.device == device }) else { return }
            }
            self.samplesQueue.async { self.microphoneLost() }
        }
        observers.append(center.addObserver(forName: AVCaptureDevice.wasDisconnectedNotification, object: nil, queue: nil, using: lost))
        observers.append(center.addObserver(forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil, using: lost))
        for name in [AVCaptureSession.runtimeErrorNotification, AVCaptureSession.didStopRunningNotification,
                     AVCaptureDevice.wasDisconnectedNotification, AVCaptureDevice.wasConnectedNotification] {
            observers.append(center.addObserver(forName: name, object: nil, queue: nil) { [weak self] note in
                let device = (note.object as? AVCaptureDevice)?.localizedName ?? ""
                let error = (note.userInfo?[AVCaptureSessionErrorKey] as? NSError).map { " \($0.code)" } ?? ""
                self?.samplesQueue.async {
                    self?.sessionEvents.append("\(note.name.rawValue.replacingOccurrences(of: "AVCapture", with: ""))\(device.isEmpty ? "" : " " + device)\(error) at \(String(format: "%.1f", ProcessInfo.processInfo.systemUptime))")
                }
            })
        }
        let watchdog = DispatchSource.makeTimerSource(queue: samplesQueue)
        watchdog.schedule(deadline: .now() + 1, repeating: 0.1)
        watchdog.setEventHandler { [weak self] in
            guard let self, self.acceptingSamples, !self.micLost, !self.watchdogHeld, self.micFormat != nil,
                  ProcessInfo.processInfo.systemUptime - self.lastMicArrival > Self.stallSeconds else { return }
            self.microphoneLost()
        }
        stallWatchdog = watchdog
        watchdog.resume()
    }

    /// Sleep stops every device; hold the stall check, and after wake give the mic a few seconds to restart.
    func holdMicrophoneWatchdog(_ hold: Bool) {
        samplesQueue.async {
            self.watchdogHeld = hold
            if !hold { self.lastMicArrival = ProcessInfo.processInfo.systemUptime + 2.5 }
        }
    }

    /// After wake, AVFoundation can leave the session stopped; restart it if so.
    func restartIfStopped() {
        sessionQueue.async { if !self.session.isRunning { self.session.startRunning() } }
    }

    private func microphoneLost() {
        guard acceptingSamples, !micLost, micFormat != nil else { return }
        micLost = true
        startSilenceFill()
        lastFallbackSignal = ProcessInfo.processInfo.systemUptime + 0.4
        let recheck = DispatchSource.makeTimerSource(queue: samplesQueue)
        recheck.schedule(deadline: .now() + 0.25, repeating: 0.25)
        recheck.setEventHandler { [weak self] in
            guard let self, self.acceptingSamples, !self.watchdogHeld, !self.fallbackSwitchInProgress else { return }
            let now = ProcessInfo.processInfo.systemUptime
            guard now >= self.fallbackRetryAfter, now - self.lastFallbackSignal > 0.6 else { return }
            self.fallbackRecoveries += 1
            self.fallbackSwitchInProgress = true
            if self.silenceTimer == nil { self.startSilenceFill() }
            self.sessionQueue.async {
                let name = self.switchToBuiltInMicrophone()
                FileHandle.standardError.write(Data("LOCALMEET replacement microphone silent; restarted \(name ?? "none"), running \(self.session.isRunning)\n".utf8))
                self.samplesQueue.async {
                    self.fallbackSwitchInProgress = false
                    self.fallbackRetryAfter = ProcessInfo.processInfo.systemUptime + Self.fallbackStartupGraceSeconds
                }
            }
        }
        fallbackWatchdog = recheck
        recheck.resume()
        fallbackSwitchInProgress = true
        sessionQueue.async {
            let name = self.switchToBuiltInMicrophone()
            FileHandle.standardError.write(Data("LOCALMEET microphone lost; now \(name ?? "silence"), running \(self.session.isRunning)\n".utf8))
            self.samplesQueue.async {
                self.fallbackSwitchInProgress = false
                self.fallbackRetryAfter = ProcessInfo.processInfo.systemUptime + Self.fallbackStartupGraceSeconds
                self.onMicrophoneLost?(name)
            }
        }
    }

    private func startSilenceFill() {
        let timer = DispatchSource.makeTimerSource(queue: samplesQueue)
        timer.schedule(deadline: .now(), repeating: 0.1)
        timer.setEventHandler { [weak self] in self?.fillMicrophoneSilence() }
        silenceTimer = timer
        timer.resume()
    }

    /// Replaces the lost microphone input with the built-in one (else the system default). Returns its name.
    private func switchToBuiltInMicrophone() -> String? {
        let candidates = AVCaptureDevice.DiscoverySession(deviceTypes: [.microphone, .external], mediaType: .audio, position: .unspecified)
            .devices.filter(\.isConnected)
        let builtIn = candidates.first { $0.transportType == Int32(bitPattern: 0x626C_746E) } // 'bltn'
        guard let device = builtIn ?? AVCaptureDevice.default(for: .audio).flatMap({ $0.isConnected ? $0 : nil }),
              let input = try? AVCaptureDeviceInput(device: device) else { return nil }
        // Swapping the input on a running session can leave it delivering nothing (seen live after a
        // Bluetooth headset dropped); a stop/start around the swap brings the new microphone up at once.
        session.stopRunning()
        session.beginConfiguration()
        for old in session.inputs.compactMap({ $0 as? AVCaptureDeviceInput }) where old.device.hasMediaType(.audio) {
            session.removeInput(old)
        }
        let added = session.canAddInput(input)
        if added { session.addInput(input) }
        session.commitConfiguration()
        session.startRunning()
        return added ? device.localizedName : nil
    }

    private func fillMicrophoneSilence(until end: CMTime? = nil) {
        guard acceptingSamples, let format = micFormat, let from = micEndHost,
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee, asbd.mSampleRate > 0 else { return }
        let target = end ?? CMClockGetTime(CMClockGetHostTimeClock())
        var frames = Int(((target - from).seconds * asbd.mSampleRate).rounded(.down))
        while frames > 0 {
            let chunk = min(frames, Int(asbd.mSampleRate / 10))
            guard let sample = Self.silence(format: format, asbd: asbd, frames: chunk, at: micEndHost!) else { return }
            submitMicrophone(sample, frames: chunk, rate: asbd.mSampleRate)
            frames -= chunk
        }
    }

    private func submitMicrophone(_ sample: CMSampleBuffer, frames: Int, rate: Double) {
        segments?.submit(.microphone, sample, clock: CMClockGetHostTimeClock())
        write(sample, type: .audio, filename: "microphone.m4a")
        microphoneCount += 1
        micEndHost = micEndHost! + CMTime(value: CMTimeValue(frames), timescale: CMTimeScale(rate))
    }

    /// A sample from the replacement microphone: convert to the track's format and append it right after what is written.
    private func appendFallback(_ sample: CMSampleBuffer) {
        guard let format = micFormat, let sourceDescription = sample.formatDescription else { return }
        fallbackSamples += 1
        if Self.isDigitalSilence(sample) { fallbackSilent += 1 } else { lastFallbackSignal = ProcessInfo.processInfo.systemUptime }
        let target = AVAudioFormat(cmAudioFormatDescription: format)
        let source = AVAudioFormat(cmAudioFormatDescription: sourceDescription)
        if fallbackConverter?.inputFormat != source {
            fallbackConverter = AVAudioConverter(from: source, to: target)
            fallbackConverter?.primeMethod = .none
        }
        let frames = AVAudioFrameCount(sample.numSamples)
        guard let converter = fallbackConverter, frames > 0,
              let input = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: frames) else { return }
        input.frameLength = frames
        guard CMSampleBufferCopyPCMDataIntoAudioBufferList(sample, at: 0, frameCount: Int32(frames),
                                                           into: input.mutableAudioBufferList) == noErr,
              let output = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: AVAudioFrameCount(Double(frames) * target.sampleRate / source.sampleRate) + 64)
        else { return }
        var supplied = false
        var error: NSError?
        converter.convert(to: output, error: &error) { _, status in
            if supplied { status.pointee = .noDataNow; return nil }
            supplied = true; status.pointee = .haveData; return input
        }
        guard error == nil, output.frameLength > 0 else { return }
        // Real replacement audio has arrived: stop the silence filler, and cover any gap before this sample.
        silenceTimer?.cancel(); silenceTimer = nil
        let host = CMClockGetHostTimeClock()
        let start = CMSyncConvertTime(sample.presentationTimeStamp, from: session.synchronizationClock ?? host, to: host)
        if let end = micEndHost, (start - end).seconds > 0.05 { fillMicrophoneSilence(until: start) }
        var converted: CMSampleBuffer?
        guard CMAudioSampleBufferCreateWithPacketDescriptions(allocator: nil, dataBuffer: nil, dataReady: false, makeDataReadyCallback: nil,
                                                              refcon: nil, formatDescription: format, sampleCount: Int(output.frameLength),
                                                              presentationTimeStamp: micEndHost!, packetDescriptions: nil,
                                                              sampleBufferOut: &converted) == noErr, let converted,
              CMSampleBufferSetDataBufferFromAudioBufferList(converted, blockBufferAllocator: nil, blockBufferMemoryAllocator: nil,
                                                             flags: 0, bufferList: output.audioBufferList) == noErr
        else { return }
        submitMicrophone(converted, frames: Int(output.frameLength), rate: target.sampleRate)
    }

    private static func isDigitalSilence(_ sample: CMSampleBuffer) -> Bool {
        guard let block = sample.dataBuffer else { return false }
        let length = CMBlockBufferGetDataLength(block)
        guard length > 0 else { return false }
        var bytes = [UInt8](repeating: 0, count: length)
        guard CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: &bytes) == noErr else { return false }
        return !bytes.contains { $0 != 0 }
    }

    private static func silence(format: CMAudioFormatDescription, asbd: AudioStreamBasicDescription, frames: Int, at pts: CMTime) -> CMSampleBuffer? {
        let planes = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0 ? Int(asbd.mChannelsPerFrame) : 1
        let bytes = frames * Int(asbd.mBytesPerFrame) * planes
        guard bytes > 0 else { return nil }
        var block: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: bytes, blockAllocator: nil,
                                                 customBlockSource: nil, offsetToData: 0, dataLength: bytes,
                                                 flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block) == noErr,
              let block, CMBlockBufferFillDataBytes(with: 0, blockBuffer: block, offsetIntoDestination: 0, dataLength: bytes) == noErr
        else { return nil }
        var sample: CMSampleBuffer?
        guard CMAudioSampleBufferCreateReadyWithPacketDescriptions(allocator: nil, dataBuffer: block, formatDescription: format,
                                                                  sampleCount: frames, presentationTimeStamp: pts,
                                                                  packetDescriptions: nil, sampleBufferOut: &sample) == noErr else { return nil }
        return sample
    }

    private func configure() throws {
        session.beginConfiguration()
        defer { session.commitConfiguration() }
        session.sessionPreset = .medium
        if mediaTypes.contains(.video) {
            try attach(.video, output: videoOutput)
            videoOutput.alwaysDiscardsLateVideoFrames = true
            videoOutput.setSampleBufferDelegate(self, queue: samplesQueue)
        }
        if mediaTypes.contains(.audio) {
            try attach(.audio, output: audioOutput)
            audioOutput.setSampleBufferDelegate(self, queue: samplesQueue)
        }
    }

    private func attach(_ mediaType: AVMediaType, output: AVCaptureOutput) throws {
        let selected = mediaType == .video ? cameraDevice : microphoneDevice
        let device: AVCaptureDevice?
        if let selected {
            let types: [AVCaptureDevice.DeviceType] = mediaType == .video ? [.builtInWideAngleCamera, .external] : [.microphone, .external]
            device = AVCaptureDevice.DiscoverySession(deviceTypes: types, mediaType: mediaType, position: .unspecified)
                .devices.first(where: { $0.uniqueID == selected })
        } else {
            device = AVCaptureDevice.default(for: mediaType)
        }
        guard let device else {
            throw DeviceFixtureError.unavailable(mediaType)
        }
        let selection = "LOCALMEET selected \(mediaType.rawValue) device: \(device.localizedName)\n"
        FileHandle.standardOutput.write(Data(selection.utf8))
        let input = try AVCaptureDeviceInput(device: device)
        guard session.canAddInput(input) else { throw DeviceFixtureError.incompatible(mediaType) }
        session.addInput(input)
        if mediaType == .audio { builtInMic = device.transportType == 0x626C_746E }
        if mediaType == .audio { bluetoothMic = [0x626C_7565, 0x626C_6561].contains(device.transportType) } // 'blue','blea'
        guard session.canAddOutput(output) else { throw DeviceFixtureError.incompatible(mediaType) }
        session.addOutput(output)
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        let time = sample.presentationTimeStamp.seconds
        guard acceptingSamples, time.isFinite, sample.isValid, sample.numSamples > 0 else { return }
        if output === videoOutput {
            segments?.submit(.camera, sample, clock: session.synchronizationClock)
            timing?.observe("camera", sample: sample, clock: session.synchronizationClock)
            write(sample, type: .video, filename: "camera.mov")
            cameraCount += 1
            cameraRange = expanded(cameraRange, time)
        } else if output === audioOutput {
            guard !micLost else { return appendFallback(sample) }
            lastMicArrival = max(lastMicArrival, ProcessInfo.processInfo.systemUptime)
            // Retry the same built-in input once. Never change the user's mute or input gain.
            // A shared camera session must not be interrupted by a microphone retry.
            if builtInMic && !mediaTypes.contains(.video) && !retriedSilentMic && !watchdogHeld {
                let now = ProcessInfo.processInfo.systemUptime
                if (AudioMeter.amplitude(sample) ?? 1) > 0.00001 {
                    zeroSince = nil
                } else if let start = zeroSince, now - start >= 2 {
                    retriedSilentMic = true
                    lastMicArrival = now + 2
                    sessionQueue.async {
                        guard self.session.isRunning else { return }
                        self.session.stopRunning()
                        self.session.startRunning()
                        FileHandle.standardError.write(Data("LOCALMEET retried silent built-in microphone once\n".utf8))
                    }
                } else if zeroSince == nil { zeroSince = now }
            }
            if bluetoothMic {
                if Self.isDigitalSilence(sample) {
                    let now = ProcessInfo.processInfo.systemUptime
                    if heardSignal, !watchdogHeld {
                        if zeroSince == nil { zeroSince = now }
                        if now - zeroSince! > Self.stallSeconds { microphoneLost(); return }
                    }
                } else {
                    heardSignal = true
                    zeroSince = nil
                }
            }
            micFormat = sample.formatDescription
            micEndHost = CMSyncConvertTime(sample.presentationTimeStamp + sample.duration,
                                           from: session.synchronizationClock ?? CMClockGetHostTimeClock(), to: CMClockGetHostTimeClock())
            segments?.submit(.microphone, sample, clock: session.synchronizationClock)
            timing?.observe("microphone", sample: sample, clock: session.synchronizationClock)
            write(sample, type: .audio, filename: "microphone.m4a")
            microphoneCount += 1
            microphoneRange = expanded(microphoneRange, time)
        }
    }

    private func write(_ sample: CMSampleBuffer, type: AVMediaType, filename: String) {
        guard let trackDirectory, writerError == nil else { return }
        do {
            let track: FixtureTrack
            if let existing = tracks[type] {
                track = existing
            } else {
                track = try FixtureTrack(url: trackDirectory.appendingPathComponent(filename), type: type, firstSample: sample)
                tracks[type] = track
            }
            let hostPTS = session.synchronizationClock.map { clock in
                CMSyncConvertTime(sample.presentationTimeStamp, from: clock, to: CMClockGetHostTimeClock()).seconds
            }
            try track.append(sample, hostPTS: hostPTS)
        } catch {
            writerError = error
        }
    }

    private func expanded(_ range: ClosedRange<Double>?, _ value: Double) -> ClosedRange<Double> {
        guard let range else { return value...value }
        return min(range.lowerBound, value)...max(range.upperBound, value)
    }

    func stop(completion: @escaping (Int, Int, Double, Result<[String], Error>) -> Void) {
        sessionQueue.async {
            self.observers.forEach(NotificationCenter.default.removeObserver)
            self.session.stopRunning()
            self.samplesQueue.async {
                self.silenceTimer?.cancel()
                self.stallWatchdog?.cancel()
                self.fallbackWatchdog?.cancel()
                if self.micLost || !self.sessionEvents.isEmpty {
                    FileHandle.standardError.write(Data("LOCALMEET mic fallback samples \(self.fallbackSamples), silent \(self.fallbackSilent), recoveries \(self.fallbackRecoveries); events: \(self.sessionEvents.joined(separator: "; "))\n".utf8))
                }
                self.fillMicrophoneSilence()
                self.acceptingSamples = false
                var overlap = 0.0
                if let camera = self.cameraRange, let mic = self.microphoneRange {
                    overlap = max(0, min(camera.upperBound, mic.upperBound) - max(camera.lowerBound, mic.lowerBound))
                }
                self.finishTracks { result in
                    completion(self.cameraCount, self.microphoneCount, overlap, result)
                }
            }
        }
    }

    private func finishTracks(completion: @escaping (Result<[String], Error>) -> Void) {
        if let writerError {
            completion(.failure(writerError))
            return
        }
        let group = DispatchGroup()
        var details: [String] = []
        var failure: Error?
        for track in tracks.values {
            group.enter()
            track.finish { result in
                self.samplesQueue.async {
                    switch result {
                    case let .success(summary): details.append(summary)
                    case let .failure(error): failure = error
                    }
                    group.leave()
                }
            }
        }
        group.notify(queue: samplesQueue) {
            if let failure {
                completion(.failure(failure))
            } else if let directory = self.trackDirectory {
                let finishedTracks = Array(self.tracks.values)
                let summaries = details.sorted()
                Task {
                    do {
                        var anchors: [FixtureFileAnchor] = []
                        for track in finishedTracks {
                            anchors.append(try await track.fileAnchor())
                        }
                        let encoder = JSONEncoder()
                        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
                        let encoded = try encoder.encode(anchors.sorted { $0.file < $1.file })
                        try encoded.write(to: directory.appendingPathComponent("file-anchors.json"), options: .withoutOverwriting)
                        completion(.success(summaries))
                    } catch {
                        completion(.failure(error))
                    }
                }
            } else {
                completion(.success(details.sorted()))
            }
        }
    }

}
