import CoreMedia
import Foundation

/// Maps host-clock samples onto a continuous recording timeline after explicit pauses.
struct PauseTimeline {
    let origin: Double
    private(set) var pausedAt: Double?
    private(set) var excludedSeconds = 0.0
    private(set) var lastResume: Double?

    mutating func pause(at host: Double) -> Bool {
        guard pausedAt == nil, host.isFinite, host >= origin else { return false }
        pausedAt = host
        return true
    }

    mutating func resume(at host: Double) -> Bool {
        guard let start = pausedAt, host.isFinite, host >= start else { return false }
        excludedSeconds += host - start
        lastResume = host
        pausedAt = nil
        return true
    }

    func project(_ host: Double) -> Double? {
        guard pausedAt == nil, host.isFinite, host >= origin,
              lastResume.map({ host >= $0 }) ?? true else { return nil }
        return host - excludedSeconds
    }

    func marker(at host: Double) -> Int64? {
        project(host).map { Int64(max(0, ($0 - origin) * 1_000_000).rounded()) }
    }
}

enum PauseTimingError: Error { case invalidTiming }

/// Keep sample durations intact and remove the paused interval from media timestamps.
func retimeForPause(_ sample: CMSampleBuffer, excludedSeconds: Double) throws -> CMSampleBuffer {
    guard excludedSeconds > 0 else { return sample }
    var needed: CMItemCount = 0
    guard CMSampleBufferGetSampleTimingInfoArray(sample, entryCount: 0, arrayToFill: nil, entriesNeededOut: &needed) == noErr,
          needed > 0 else { throw PauseTimingError.invalidTiming }
    let invalid = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: .invalid, decodeTimeStamp: .invalid)
    var timings = Array(repeating: invalid, count: needed)
    guard CMSampleBufferGetSampleTimingInfoArray(sample, entryCount: needed, arrayToFill: &timings, entriesNeededOut: nil) == noErr else {
        throw PauseTimingError.invalidTiming
    }
    let offset = CMTime(seconds: excludedSeconds, preferredTimescale: 1_000_000_000)
    for index in timings.indices {
        if timings[index].presentationTimeStamp.isValid {
            timings[index].presentationTimeStamp = CMTimeSubtract(timings[index].presentationTimeStamp, offset)
        }
        if timings[index].decodeTimeStamp.isValid {
            timings[index].decodeTimeStamp = CMTimeSubtract(timings[index].decodeTimeStamp, offset)
        }
    }
    var copy: CMSampleBuffer?
    guard CMSampleBufferCreateCopyWithNewTiming(allocator: kCFAllocatorDefault, sampleBuffer: sample,
          sampleTimingEntryCount: timings.count, sampleTimingArray: &timings, sampleBufferOut: &copy) == noErr,
          let copy else { throw PauseTimingError.invalidTiming }
    return copy
}
