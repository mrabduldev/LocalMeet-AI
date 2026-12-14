import AVFoundation
import CoreMedia
import CoreVideo
import Foundation

func videoFrame(host: Double) throws -> CMSampleBuffer {
    var pixel: CVPixelBuffer?
    guard CVPixelBufferCreate(nil, 160, 96, kCVPixelFormatType_32BGRA, nil, &pixel) == kCVReturnSuccess,
          let pixel else { fatalError("pixel buffer") }
    var format: CMVideoFormatDescription?
    guard CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pixel, formatDescriptionOut: &format) == noErr,
          let format else { fatalError("video format") }
    var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 25),
                                    presentationTimeStamp: CMTime(seconds: host, preferredTimescale: 48_000),
                                    decodeTimeStamp: .invalid)
    var sample: CMSampleBuffer?
    guard CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: pixel, formatDescription: format,
                                                   sampleTiming: &timing, sampleBufferOut: &sample) == noErr,
          let sample else { fatalError("video sample") }
    return sample
}

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let writer = try LiveSegmentWriter(root: root, interrupt: false)
let fault = DispatchSemaphore(value: 0)
writer.enableLiveHealthMonitor(timeout: 1.5) { fault.signal() }
let origin = 100.0
let clock = CMClockGetHostTimeClock()
let audio = try SyntheticAudio(startSeconds: origin)
writer.begin(at: origin)
func submit(_ index: Int, mic: Bool) throws {
    let host = origin + Double(index) / 100
    let pcm = try audio.sampleBuffer(index: index)
    writer.submit(.systemAudio, pcm, clock: clock)
    if mic { writer.submit(.microphone, pcm, clock: clock) }
    if index % 4 == 0 {
        let sample = try videoFrame(host: host)
        writer.submit(.screen, sample, clock: clock)
        writer.submit(.camera, sample, clock: clock)
    }
}
for index in 0..<360 {
    try submit(index, mic: true)
    Thread.sleep(forTimeInterval: 0.01)
}
var detected = false
for index in 360..<700 {
    try submit(index, mic: false)
    Thread.sleep(forTimeInterval: 0.01)
    if fault.wait(timeout: .now()) == .success { detected = true; break }
}
guard detected else { fatalError("microphone stall not detected") }
let done = DispatchSemaphore(value: 0)
writer.stop { result in
    guard case .failure(let failure) = result,
          case LiveSegmentError.sourceStalled(.microphone) = failure else {
        fatalError("expected source-specific microphone fault: \(result)")
    }
    done.signal()
}
guard done.wait(timeout: .now() + 10) == .success else { fatalError("stop timeout") }
guard FileManager.default.fileExists(atPath: root.appendingPathComponent("group-0/group.json").path) else { fatalError("committed first group missing") }
print("Microphone delivery stall detected; completed original group preserved.")
