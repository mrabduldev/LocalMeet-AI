import AVFoundation
import AudioToolbox
import CoreAudio
import CoreMedia
import Foundation

enum SystemAudioTapError: Error, CustomStringConvertible {
    case status(String, OSStatus)
    case missingOutputDevice
    case invalidFormat

    var description: String {
        switch self {
        case let .status(step, status): return "\(step) failed (OSStatus \(status))"
        case .missingOutputDevice: return "No default audio output device is available"
        case .invalidFormat: return "The system audio tap reported an unsupported format"
        }
    }
}

/// System audio without screen capture: a private Core Audio global process tap (macOS 14.2+)
/// read through a private aggregate device. This helper process is excluded from the tap.
/// Buffers carry host-clock presentation times from the IO cycle's input timestamp.
/// The aggregate device runs at its output device's rate, which can differ from the tap format:
/// a Bluetooth headset in call mode drops to 16 or 24 kHz. Such buffers are resampled to the tap format.
final class SystemAudioTap {
    private let segments: LiveSegmentWriter?
    private let timing: CaptureTiming?
    private let queue = DispatchQueue(label: "dev.localmeet.system-audio-tap", qos: .userInteractive)
    private let hostClock = CMClockGetHostTimeClock()
    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    private var procID: AudioDeviceIOProcID?
    private var format: CMAudioFormatDescription?
    private var streamFormat = AudioStreamBasicDescription()
    private let countLock = NSLock()
    private var accepting = false
    private(set) var buffers = 0
    private(set) var missingHostTime = 0
    private var ioCalls = 0
    private var emptyCalls = 0
    private var deviceRate = 0.0
    private var converter: AVAudioConverter?
    private var resampledBuffers = 0
    private var rateListener: AudioObjectPropertyListenerBlock?

    init(segments: LiveSegmentWriter?, timing: CaptureTiming?) {
        self.segments = segments
        self.timing = timing
    }

    private static func check(_ status: OSStatus, _ step: String) throws {
        guard status == noErr else { throw SystemAudioTapError.status(step, status) }
    }

    private static func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                                   mElement: kAudioObjectPropertyElementMain)
    }

    private static func ownProcessObject() -> AudioObjectID? {
        var pid = getpid()
        var object = AudioObjectID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        var address = address(kAudioHardwarePropertyTranslatePIDToProcessObject)
        let status = AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &address,
                                                UInt32(MemoryLayout<pid_t>.size), &pid, &size, &object)
        return status == noErr && object != kAudioObjectUnknown ? object : nil
    }

    private static func defaultOutputUID() throws -> String {
        var device = AudioObjectID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        var address = address(kAudioHardwarePropertyDefaultSystemOutputDevice)
        try check(AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &address, 0, nil, &size, &device),
                  "Reading the default output device")
        guard device != kAudioObjectUnknown else { throw SystemAudioTapError.missingOutputDevice }
        var uid: Unmanaged<CFString>?
        size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        address = Self.address(kAudioDevicePropertyDeviceUID)
        try check(AudioObjectGetPropertyData(device, &address, 0, nil, &size, &uid), "Reading the output device UID")
        guard let uid else { throw SystemAudioTapError.missingOutputDevice }
        return uid.takeRetainedValue() as String
    }

    /// Creates the tap and starts IO. Samples are discarded until `beginRecording`.
    func start() throws {
        let description = CATapDescription(stereoGlobalTapButExcludeProcesses: Self.ownProcessObject().map { [$0] } ?? [])
        description.uuid = UUID()
        description.name = "LocalMeet system audio"
        description.isPrivate = true
        description.muteBehavior = .unmuted
        try Self.check(AudioHardwareCreateProcessTap(description, &tapID), "Creating the system audio tap")

        var address = Self.address(kAudioTapPropertyFormat)
        var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        try Self.check(AudioObjectGetPropertyData(tapID, &address, 0, nil, &size, &streamFormat), "Reading the tap format")
        guard streamFormat.mFormatID == kAudioFormatLinearPCM, streamFormat.mSampleRate > 0,
              streamFormat.mBytesPerFrame > 0, streamFormat.mChannelsPerFrame > 0 else { throw SystemAudioTapError.invalidFormat }
        var described: CMAudioFormatDescription?
        try Self.check(CMAudioFormatDescriptionCreate(allocator: kCFAllocatorDefault, asbd: &streamFormat, layoutSize: 0,
                                                      layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil,
                                                      formatDescriptionOut: &described), "Describing the tap format")
        format = described

        let outputUID = try Self.defaultOutputUID()
        let aggregate: [String: Any] = [
            kAudioAggregateDeviceNameKey: "LocalMeet System Audio",
            kAudioAggregateDeviceUIDKey: "dev.localmeet.system-audio.\(UUID().uuidString)",
            kAudioAggregateDeviceMainSubDeviceKey: outputUID,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: outputUID]],
            kAudioAggregateDeviceTapListKey: [[kAudioSubTapDriftCompensationKey: true,
                                               kAudioSubTapUIDKey: description.uuid.uuidString]],
        ]
        try Self.check(AudioHardwareCreateAggregateDevice(aggregate as CFDictionary, &aggregateID),
                       "Creating the system audio device")
        try Self.check(AudioDeviceCreateIOProcIDWithBlock(&procID, aggregateID, queue) { [weak self] _, input, inputTime, _, _ in
            self?.receive(input, inputTime)
        }, "Creating the system audio reader")
        deviceRate = readDeviceRate()
        var rateAddress = Self.address(kAudioDevicePropertyNominalSampleRate)
        let listener: AudioObjectPropertyListenerBlock = { [weak self] _, _ in
            guard let self else { return }
            self.deviceRate = self.readDeviceRate()
            self.converter = nil
        }
        if AudioObjectAddPropertyListenerBlock(aggregateID, &rateAddress, queue, listener) == noErr { rateListener = listener }
        try Self.check(AudioDeviceStart(aggregateID, procID), "Starting system audio")
        let line = "LOCALMEET selected system audio tap: \(Int(streamFormat.mSampleRate)) Hz, \(streamFormat.mChannelsPerFrame) ch, device \(Int(deviceRate)) Hz\n"
        FileHandle.standardOutput.write(Data(line.utf8))
    }

    // Core Audio delivers no tap IO while the system is silent. Silence is synthesized on the
    // same queue so system audio stays continuous; real buffers are trimmed to never overlap it.
    private static let silenceIdleSeconds = 0.2
    private static let silenceTrailSeconds = 0.15
    private static let silenceChunkFrames = 480
    private var coveredUntil: Double?
    private var lastIOHost = 0.0
    private var silenceTimer: DispatchSourceTimer?
    private var silenceBuffers = 0
    private var trimmedFrames = 0
    private var droppedOverlap = 0

    func beginRecording() {
        countLock.lock(); accepting = true; countLock.unlock()
        queue.async { [self] in
            coveredUntil = CMClockGetTime(hostClock).seconds
            let timer = DispatchSource.makeTimerSource(queue: queue)
            timer.schedule(deadline: .now() + 0.05, repeating: 0.05)
            timer.setEventHandler { [weak self] in
                guard let self, let covered = self.coveredUntil else { return }
                let now = CMClockGetTime(self.hostClock).seconds
                if now - covered > Self.silenceIdleSeconds { self.fillSilence(until: now - Self.silenceTrailSeconds) }
            }
            silenceTimer = timer
            timer.resume()
        }
    }

    private var rate: Double { streamFormat.mSampleRate }

    /// The rate the aggregate device's IO actually runs at; falls back to the tap format.
    private func readDeviceRate() -> Double {
        var value = Float64(0)
        var size = UInt32(MemoryLayout<Float64>.size)
        var address = Self.address(kAudioDevicePropertyNominalSampleRate)
        let status = AudioObjectGetPropertyData(aggregateID, &address, 0, nil, &size, &value)
        return status == noErr && value > 0 ? value : streamFormat.mSampleRate
    }

    /// Converts one IO buffer recorded at `deviceRate` into the tap format at `rate`.
    private func resample(_ input: UnsafePointer<AudioBufferList>, frames: Int) -> AVAudioPCMBuffer? {
        var source = streamFormat
        source.mSampleRate = deviceRate
        guard let sourceFormat = AVAudioFormat(streamDescription: &source),
              let targetFormat = AVAudioFormat(streamDescription: &streamFormat),
              let wrapped = AVAudioPCMBuffer(pcmFormat: sourceFormat, bufferListNoCopy: input, deallocator: nil)
        else { return nil }
        wrapped.frameLength = AVAudioFrameCount(frames)
        if converter == nil || converter?.inputFormat.sampleRate != deviceRate {
            converter = AVAudioConverter(from: sourceFormat, to: targetFormat)
            converter?.primeMethod = .none
        }
        guard let converter,
              let output = AVAudioPCMBuffer(pcmFormat: targetFormat,
                                            frameCapacity: AVAudioFrameCount(Double(frames) * rate / deviceRate) + 64)
        else { return nil }
        var supplied = false
        var failure: NSError?
        let status = converter.convert(to: output, error: &failure) { _, outStatus in
            if supplied { outStatus.pointee = .noDataNow; return nil }
            supplied = true
            outStatus.pointee = .haveData
            return wrapped
        }
        guard status != .error, failure == nil else { return nil }
        return output
    }

    /// Before a pause boundary: when the tap is idle, cover silence up to now so the pause
    /// does not leave the silence fill's safety lag as a declared gap.
    func coverSilenceBeforeBoundary() {
        queue.sync {
            let now = CMClockGetTime(hostClock).seconds
            guard coveredUntil != nil, now - lastIOHost > 0.05 else { return }
            fillSilence(until: now)
        }
    }

    /// Emits zero frames from the covered timeline up to (not past) host time `end`.
    private func fillSilence(until end: Double) {
        guard let covered = coveredUntil else { return }
        var frames = Int(((end - covered) * rate + 0.000_001).rounded(.down))
        let interleaved = streamFormat.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0
        let bufferCount = interleaved ? 1 : Int(streamFormat.mChannelsPerFrame)
        while frames > 0 {
            let chunk = min(frames, Self.silenceChunkFrames)
            let bytes = chunk * Int(streamFormat.mBytesPerFrame)
            let list = AudioBufferList.allocate(maximumBuffers: bufferCount)
            let storage = UnsafeMutableRawPointer.allocate(byteCount: bytes * bufferCount, alignment: 16)
            storage.initializeMemory(as: UInt8.self, repeating: 0, count: bytes * bufferCount)
            for index in 0..<bufferCount {
                list[index] = AudioBuffer(mNumberChannels: interleaved ? streamFormat.mChannelsPerFrame : 1,
                                          mDataByteSize: UInt32(bytes), mData: storage + index * bytes)
            }
            let emitted = emit(list.unsafePointer, frames: chunk, at: coveredUntil!)
            storage.deallocate()
            free(list.unsafeMutablePointer)
            guard emitted else { return }
            silenceBuffers += 1
            frames -= chunk
        }
    }

    /// Submits `frames` frames starting at host time `start` and advances the covered timeline.
    @discardableResult
    private func emit(_ input: UnsafePointer<AudioBufferList>, frames: Int, at start: Double) -> Bool {
        guard let format, frames > 0 else { return false }
        var timingInfo = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: CMTimeScale(rate)),
                                            presentationTimeStamp: CMTime(seconds: start, preferredTimescale: 1_000_000_000),
                                            decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        guard CMSampleBufferCreate(allocator: kCFAllocatorDefault, dataBuffer: nil, dataReady: false,
                                   makeDataReadyCallback: nil, refcon: nil, formatDescription: format,
                                   sampleCount: frames, sampleTimingEntryCount: 1, sampleTimingArray: &timingInfo,
                                   sampleSizeEntryCount: 0, sampleSizeArray: nil, sampleBufferOut: &sample) == noErr,
              let sample,
              CMSampleBufferSetDataBufferFromAudioBufferList(sample, blockBufferAllocator: kCFAllocatorDefault,
                                                             blockBufferMemoryAllocator: kCFAllocatorDefault,
                                                             flags: 0, bufferList: input) == noErr else { return false }
        segments?.submit(.systemAudio, sample, clock: hostClock)
        timing?.observe("system_audio", sample: sample, clock: hostClock)
        coveredUntil = start + Double(frames) / rate
        return true
    }

    private func receive(_ input: UnsafePointer<AudioBufferList>, _ inputTime: UnsafePointer<AudioTimeStamp>) {
        countLock.lock()
        let enabled = accepting
        ioCalls += 1
        if input.pointee.mNumberBuffers == 0 || input.pointee.mBuffers.mDataByteSize == 0 { emptyCalls += 1 }
        countLock.unlock()
        guard enabled, coveredUntil != nil else { return }
        let incoming = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
        guard let first = incoming.first, first.mDataByteSize > 0 else { return }
        let ioFrames = Int(first.mDataByteSize / streamFormat.mBytesPerFrame)
        guard ioFrames > 0 else { return }
        guard inputTime.pointee.mFlags.contains(.hostTimeValid) else {
            countLock.lock(); missingHostTime += 1; countLock.unlock()
            return
        }
        var start = CMClockMakeHostTimeFromSystemUnits(inputTime.pointee.mHostTime).seconds
        lastIOHost = CMClockGetTime(hostClock).seconds
        var input = input
        var frames = ioFrames
        var converted: AVAudioPCMBuffer?
        if abs(deviceRate - rate) > 0.5 {
            guard let output = resample(input, frames: frames), output.frameLength > 0 else { return }
            converted = output
            input = UnsafePointer(output.audioBufferList)
            frames = Int(output.frameLength)
            resampledBuffers += 1
            // The converter's output length jitters by a few frames; stay continuous unless the clock really jumps.
            if abs(start - coveredUntil!) < 0.01 { start = coveredUntil! }
        }
        defer { withExtendedLifetime(converted) {} }
        let list = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
        // The tap was silent until this buffer: close the gap with silence at the exact sample clock.
        if start - coveredUntil! >= 1 / rate { fillSilence(until: start) }
        let skip = max(0, Int(((coveredUntil! - start) * rate - 0.000_001).rounded(.up)))
        guard skip < frames else { droppedOverlap += 1; return }
        var emitted: Bool
        if skip == 0 {
            emitted = emit(input, frames: frames, at: start)
        } else {
            // Drop the leading frames already covered by synthesized silence.
            let trimmed = AudioBufferList.allocate(maximumBuffers: list.count)
            let offset = skip * Int(streamFormat.mBytesPerFrame)
            for (index, buffer) in list.enumerated() {
                trimmed[index] = AudioBuffer(mNumberChannels: buffer.mNumberChannels,
                                             mDataByteSize: buffer.mDataByteSize - UInt32(offset),
                                             mData: buffer.mData.map { $0 + offset })
            }
            emitted = emit(trimmed.unsafePointer, frames: frames - skip, at: start + Double(skip) / rate)
            free(trimmed.unsafeMutablePointer)
            trimmedFrames += skip
        }
        if emitted { countLock.lock(); buffers += 1; countLock.unlock() }
    }

    func stop() {
        countLock.lock(); accepting = false; countLock.unlock()
        queue.sync { silenceTimer?.cancel(); silenceTimer = nil }
        if aggregateID != kAudioObjectUnknown, let rateListener {
            var rateAddress = Self.address(kAudioDevicePropertyNominalSampleRate)
            AudioObjectRemovePropertyListenerBlock(aggregateID, &rateAddress, queue, rateListener)
        }
        rateListener = nil
        if aggregateID != kAudioObjectUnknown, let procID {
            AudioDeviceStop(aggregateID, procID)
            AudioDeviceDestroyIOProcID(aggregateID, procID)
        }
        procID = nil
        if aggregateID != kAudioObjectUnknown { AudioHardwareDestroyAggregateDevice(aggregateID) }
        aggregateID = AudioObjectID(kAudioObjectUnknown)
        if tapID != kAudioObjectUnknown { AudioHardwareDestroyProcessTap(tapID) }
        tapID = AudioObjectID(kAudioObjectUnknown)
    }

    var counts: (buffers: Int, missingHostTime: Int) {
        countLock.lock(); defer { countLock.unlock() }
        return (buffers, missingHostTime)
    }

    var diagnostics: String {
        countLock.lock(); defer { countLock.unlock() }
        return "io callbacks \(ioCalls), empty \(emptyCalls), accepted \(buffers), silence buffers \(silenceBuffers), device rate \(Int(deviceRate)), resampled \(resampledBuffers), trimmed frames \(trimmedFrames), dropped overlapping \(droppedOverlap), missing host time \(missingHostTime)"
    }
}
