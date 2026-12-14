import CoreMedia
import CoreVideo
import Foundation

func expect(_ condition: Bool, _ description: String) {
    guard condition else { fatalError(description) }
}
var timeline = PauseTimeline(origin: 100)
expect(timeline.project(101) == 101, "unchanged before pause")
expect(timeline.pause(at: 102), "pause")
expect(timeline.project(104) == nil, "paused samples discarded")
expect(timeline.marker(at: 104) == nil, "paused marker")
expect(timeline.resume(at: 107), "resume")
expect(timeline.project(106.99) == nil, "late paused sample discarded")
expect(timeline.project(107) == 102, "removed five-second gap")
expect(timeline.pause(at: 109), "second pause")
expect(timeline.resume(at: 112), "second resume")
expect(timeline.excludedSeconds == 8, "cumulative pause")
expect(timeline.marker(at: 113) == 5_000_000, "marker excludes pauses")
var pixel: CVPixelBuffer?
expect(CVPixelBufferCreate(kCFAllocatorDefault, 16, 16, kCVPixelFormatType_32BGRA, nil, &pixel) == kCVReturnSuccess, "pixel buffer")
var format: CMVideoFormatDescription?
expect(CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: pixel!, formatDescriptionOut: &format) == noErr, "format")
var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 30), presentationTimeStamp: CMTime(value: 113, timescale: 1), decodeTimeStamp: .invalid)
var sample: CMSampleBuffer?
expect(CMSampleBufferCreateReadyWithImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: pixel!, formatDescription: format!, sampleTiming: &timing, sampleBufferOut: &sample) == noErr, "sample")
let shifted = try retimeForPause(sample!, excludedSeconds: timeline.excludedSeconds)
expect(shifted.presentationTimeStamp.seconds == 105, "media timestamps shifted")
expect(shifted.duration == sample!.duration, "sample duration unchanged")
expect(!shifted.decodeTimeStamp.isValid, "invalid DTS preserved")
print("Pause timeline and actual CoreMedia video sample retiming passed.")
