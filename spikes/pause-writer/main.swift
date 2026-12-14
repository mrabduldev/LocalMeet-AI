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
let sources: [LiveSource] = CommandLine.arguments.contains("--screen-system") ? [.screen, .systemAudio] : LiveSource.allCases
let writer = try LiveSegmentWriter(root: root, interrupt: false, sources: sources)
let monitorPause = CommandLine.arguments.contains("--monitor-pause")
if monitorPause { writer.enableLiveHealthMonitor(timeout: 1.2) { fatalError("pause triggered source timeout") } }
let origin = 100.0
let audio = try SyntheticAudio(startSeconds: origin)
let clock = CMClockGetHostTimeClock()
writer.begin(at: origin)
func submit(_ index: Int) throws {
    let host = origin + Double(index) / 100
    let pcm = try audio.sampleBuffer(index: index)
    if !CommandLine.arguments.contains("--audio-gap") || !(75..<85).contains(index) { writer.submit(.systemAudio, pcm, clock: clock) }
    writer.submit(.microphone, pcm, clock: clock)
    if index % 4 == 0 {
        let sample = try videoFrame(host: host)
        writer.submit(.screen, sample, clock: clock)
        writer.submit(.camera, sample, clock: clock)
    }
}
for index in 0..<150 {
    try submit(index)
    Thread.sleep(forTimeInterval: 0.01)
}
let paused = DispatchSemaphore(value: 0)
writer.pause(at: 101.5) { paused.signal() }
guard paused.wait(timeout: .now() + 5) == .success else { fatalError("pause timeout") }
for index in 150..<200 { try submit(index) }
if monitorPause { Thread.sleep(forTimeInterval: 2.5) }
let resumed = DispatchSemaphore(value: 0)
writer.resume(at: 105.5) { resumed.signal() }
guard resumed.wait(timeout: .now() + 5) == .success else { fatalError("resume timeout") }
try submit(500) // late paused sample, must not enter the movie
for index in 550..<880 {
    try submit(index)
    Thread.sleep(forTimeInterval: 0.01)
}
let done = DispatchSemaphore(value: 0)
var groups = 0
writer.stop { result in
    switch result {
    case .success(let count): groups = count
    case .failure(let error): fatalError("writer failed: \(error)")
    }
    done.signal()
}
guard done.wait(timeout: .now() + 20) == .success, groups == 2 else { fatalError("expected two committed groups") }
print("Selected-track writer committed \(groups) groups after excluding four paused seconds.")
