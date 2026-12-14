import AVFoundation

enum FixtureTrackError: Error {
    case invalidFormat
    case cannotStart
    case cannotAppend
    case cannotFinish
    case missingAnchor
}

struct FixtureFileAnchor: Encodable {
    let file: String
    let firstWrittenHostPTS: Double
    let firstNativeDecodedPTS: Double
}

final class FixtureTrack {
    private let writer: AVAssetWriter
    private let type: AVMediaType
    private var firstWrittenHostPTS: Double?
    private let input: AVAssetWriterInput
    private(set) var appended = 0
    private(set) var dropped = 0

    init(url: URL, type: AVMediaType, firstSample: CMSampleBuffer) throws {
        self.type = type
        guard let format = firstSample.formatDescription else { throw FixtureTrackError.invalidFormat }
        let settings: [String: Any]
        if type == .video {
            let dimensions = CMVideoFormatDescriptionGetDimensions(format)
            settings = [
                AVVideoCodecKey: AVVideoCodecType.h264,
                AVVideoWidthKey: Int(dimensions.width),
                AVVideoHeightKey: Int(dimensions.height)
            ]
        } else {
            guard let audioFormat = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee else {
                throw FixtureTrackError.invalidFormat
            }
            settings = [
                AVFormatIDKey: kAudioFormatMPEG4AAC,
                AVSampleRateKey: audioFormat.mSampleRate,
                AVNumberOfChannelsKey: Int(audioFormat.mChannelsPerFrame)
            ]
        }

        writer = try AVAssetWriter(outputURL: url, fileType: type == .video ? .mov : .m4a)
        input = AVAssetWriterInput(mediaType: type, outputSettings: settings, sourceFormatHint: format)
        input.expectsMediaDataInRealTime = true
        guard writer.canAdd(input) else { throw FixtureTrackError.invalidFormat }
        writer.add(input)
        guard writer.startWriting() else { throw writer.error ?? FixtureTrackError.cannotStart }
        writer.startSession(atSourceTime: firstSample.presentationTimeStamp)
    }

    func append(_ sample: CMSampleBuffer, hostPTS: Double? = nil) throws {
        guard input.isReadyForMoreMediaData else {
            dropped += 1
            return
        }
        guard input.append(sample) else { throw writer.error ?? FixtureTrackError.cannotAppend }
        if appended == 0 { firstWrittenHostPTS = hostPTS }
        appended += 1
    }

    func finish(completion: @escaping (Result<String, Error>) -> Void) {
        input.markAsFinished()
        writer.finishWriting {
            guard self.writer.status == .completed else {
                completion(.failure(self.writer.error ?? FixtureTrackError.cannotFinish))
                return
            }
            completion(.success("\(self.writer.outputURL.lastPathComponent): \(self.appended) buffers written, \(self.dropped) skipped"))
        }
    }

    func fileAnchor() async throws -> FixtureFileAnchor {
        guard let firstWrittenHostPTS, firstWrittenHostPTS.isFinite else { throw FixtureTrackError.missingAnchor }
        let asset = AVURLAsset(url: writer.outputURL)
        guard let track = try await asset.loadTracks(withMediaType: type).first else {
            throw FixtureTrackError.missingAnchor
        }
        let reader = try AVAssetReader(asset: asset)
        let settings = type == .audio
            ? [AVFormatIDKey: kAudioFormatLinearPCM]
            : [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        let output = AVAssetReaderTrackOutput(track: track, outputSettings: settings)
        guard reader.canAdd(output) else { throw FixtureTrackError.missingAnchor }
        reader.add(output)
        guard reader.startReading() else { throw reader.error ?? FixtureTrackError.missingAnchor }
        defer { reader.cancelReading() }
        guard let pts = output.copyNextSampleBuffer()?.presentationTimeStamp.seconds, pts.isFinite else {
            throw reader.error ?? FixtureTrackError.missingAnchor
        }
        return FixtureFileAnchor(
            file: writer.outputURL.lastPathComponent,
            firstWrittenHostPTS: firstWrittenHostPTS,
            firstNativeDecodedPTS: pts
        )
    }

}
