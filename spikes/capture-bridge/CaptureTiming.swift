import CoreMedia
import Foundation
import ScreenCaptureKit

private struct StreamTiming: Encodable {
    var samples = 0
    var firstHostPTS: Double?
    var lastHostPTS: Double?
    var outOfOrder = 0
    var unavailableClock = 0
    var largestStepSeconds = 0.0

    mutating func observe(_ time: Double?) {
        samples += 1
        guard let time, time.isFinite else {
            unavailableClock += 1
            return
        }
        if firstHostPTS == nil { firstHostPTS = time }
        if let lastHostPTS {
            let delta = time - lastHostPTS
            if delta < 0 { outOfOrder += 1 }
            largestStepSeconds = max(largestStepSeconds, delta)
        }
        lastHostPTS = time
    }
}

final class CaptureTiming: NSObject, SCStreamOutput {
    var segmentWriter: LiveSegmentWriter?
    private let hostClock = CMClockGetHostTimeClock()
    private let lock = NSLock()
    private var timing: [String: StreamTiming] = [:]

    func observe(_ name: String, sample: CMSampleBuffer, clock: CMClock?) {
        let hostTime = clock.map {
            CMSyncConvertTime(sample.presentationTimeStamp, from: $0, to: hostClock).seconds
        }
        lock.lock()
        defer { lock.unlock() }
        timing[name, default: StreamTiming()].observe(hostTime)
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard sampleBuffer.isValid, sampleBuffer.numSamples > 0 else { return }
        switch type {
        case .screen:
            guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
                  let rawStatus = attachments.first?[.status] as? Int,
                  SCFrameStatus(rawValue: rawStatus) == .complete else { return }
            segmentWriter?.submit(.screen, sampleBuffer, clock: stream.synchronizationClock)
            observe("screen", sample: sampleBuffer, clock: stream.synchronizationClock)
        case .audio:
            segmentWriter?.submit(.systemAudio, sampleBuffer, clock: stream.synchronizationClock)
            observe("system_audio", sample: sampleBuffer, clock: stream.synchronizationClock)
        default:
            break
        }
    }

    func save(to url: URL) throws {
        lock.lock()
        let snapshot = timing
        lock.unlock()
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try encoder.encode(snapshot).write(to: url, options: .withoutOverwriting)
    }
}
