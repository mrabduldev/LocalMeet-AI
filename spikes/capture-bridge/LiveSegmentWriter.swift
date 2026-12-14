import AVFoundation
import Darwin
import Foundation

enum LiveSource: String, CaseIterable {
    case screen, systemAudio = "system_audio", camera, microphone

    var type: AVMediaType { self == .screen || self == .camera ? .video : .audio }
    var filename: String { rawValue + (type == .video ? ".mov" : ".m4a") }
}

enum LiveSegmentError: Error {
    case missingClock(LiveSource)
    case sourceStalled(LiveSource)
    case lowDisk
    case diskStatusUnavailable
    case backpressure
    case incomplete(Int)
    case publish(Int32)
}

private struct LiveAudioGap: Codable {
    let startHostPTS: Double
    let endHostPTS: Double
}

private struct LiveTrackEntry: Codable {
    let source: String
    let file: String
    let firstHostPTS: Double
    let lastHostPTS: Double
    let validHostEndPTS: Double?
    let audioGaps: [LiveAudioGap]?
    let buffers: Int
    let sha256: String
}

private struct LiveSegmentEntry: Codable {
    let sequence: Int
    let timelineHostZero: Double
    let startSeconds: Double
    let tracks: [LiveTrackEntry]
    let selectedSources: [String]?
}

private final class LiveGroup {
    let number: Int
    let directory: URL
    var writers: [LiveSource: FixtureTrack] = [:]
    var first: [LiveSource: Double] = [:]
    var last: [LiveSource: Double] = [:]
    var validEnd: [LiveSource: Double] = [:]
    var audioGaps: [LiveSource: [LiveAudioGap]] = [:]

    init(number: Int, directory: URL) {
        self.number = number
        self.directory = directory
    }
}

/// Queue and slot limits apply to this small local capture probe.
final class LiveSegmentWriter {
    private let root: URL
    private let lockDescriptor: Int32
    private let interrupt: Bool
    private let sources: [LiveSource]
    private let minimumFreeBytes: UInt64
    private let queue = DispatchQueue(label: "dev.localmeet.live-segments")
    private let slots = DispatchSemaphore(value: 48)
    private let health = NSLock()
    private var overflow = false
    private var accepting = true
    private let groupLength = 3.0
    private let hostClock = CMClockGetHostTimeClock()
    private var timeline: PauseTimeline?
    private var meters: [LiveSource: AudioMeter] = [:]
    private var acceptedPTS: [LiveSource: Double] = [:]
    private var acceptedAudioEnd: [LiveSource: Double] = [:]
    private var resumeAwaitingSources: Set<LiveSource> = []
    private var groups: [Int: LiveGroup] = [:]
    private var ready: [Int: LiveGroup] = [:]
    private var latest: [LiveSource: Int] = [:]
    private var nextPublish = 0
    private var finalizing = 0
    private var failure: Error? {
        didSet {
            guard oldValue == nil, let failure else { return }
            let message: String
            if case LiveSegmentError.sourceStalled(let source) = failure {
                message = "No samples arrived from \(source.rawValue). The completed groups will be recovered."
            } else if case LiveSegmentError.lowDisk = failure {
                message = "Recording stopped because free space reached the safety reserve. Completed groups will be recovered."
            } else if case LiveSegmentError.diskStatusUnavailable = failure {
                message = "Recording stopped because free space could not be checked. Completed groups will be recovered."
            } else {
                message = "Recording writer stopped: \(failure). The completed groups will be recovered."
            }
            FileHandle.standardOutput.write(Data(("LOCALMEET fault " + message + "\n").utf8))
            healthTimer?.cancel()
            onHealthFailure?()
        }
    }
    // Enabled only on a live desktop capture. Synthetic host-clock fixtures keep their manually controlled time.
    private var healthTimer: DispatchSourceTimer?
    private var onHealthFailure: (() -> Void)?
    private var lastArrival: [LiveSource: Double] = [:]
    private var healthGraceSeconds = 6.0
    private var completion: ((Result<Int, Error>) -> Void)?
    private var ending = false

    init(root: URL, interrupt: Bool, sources: [LiveSource] = LiveSource.allCases, minimumFreeBytes: UInt64 = 512 * 1024 * 1024) throws {
        self.root = root
        self.interrupt = interrupt
        self.minimumFreeBytes = minimumFreeBytes
        self.sources = LiveSource.allCases.filter { sources.contains($0) }
        guard !self.sources.isEmpty, self.sources.count == sources.count else { throw LiveSegmentError.incomplete(0) }
        try Self.checkDisk(at: root.deletingLastPathComponent(), reserve: minimumFreeBytes)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        lockDescriptor = try Self.lock(root, create: true)
    }

    static func checkDisk(at path: URL, reserve: UInt64) throws {
        let attributes: [FileAttributeKey: Any]
        do { attributes = try FileManager.default.attributesOfFileSystem(forPath: path.path) }
        catch { throw LiveSegmentError.diskStatusUnavailable }
        guard let free = attributes[.systemFreeSize] as? NSNumber else { throw LiveSegmentError.diskStatusUnavailable }
        guard free.uint64Value >= reserve else { throw LiveSegmentError.lowDisk }
    }

    deinit { close(lockDescriptor) }

    private static func lock(_ root: URL, create: Bool) throws -> Int32 {
        let path = root.appendingPathComponent(".writer-lock").path
        let flags = create ? O_CREAT | O_RDWR : O_RDWR
        let descriptor = open(path, flags, 0o600)
        guard descriptor >= 0 else { throw LiveSegmentError.publish(errno) }
        guard flock(descriptor, LOCK_EX | LOCK_NB) == 0 else {
            let error = errno
            close(descriptor)
            throw LiveSegmentError.publish(error)
        }
        return descriptor
    }

    static func recover(_ root: URL) throws -> (groups: Int, quarantined: Int) {
        let descriptor = try lock(root, create: false)
        defer { close(descriptor) }
        let fm = FileManager.default
        let contents = try fm.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
        let committed = contents.filter { $0.lastPathComponent.hasPrefix("group-") && $0.pathExtension.isEmpty }
        let paths = Set(committed.map(\.lastPathComponent))
        var selection: [LiveSource]?
        for index in 0..<committed.count {
            let name = "group-\(index)"
            guard paths.contains(name) else { throw LiveSegmentError.incomplete(index) }
            let directory = root.appendingPathComponent(name, isDirectory: true)
            let data = try Data(contentsOf: directory.appendingPathComponent("group.json"))
            let metadata = try JSONDecoder().decode(LiveSegmentEntry.self, from: data)
            let names = metadata.selectedSources ?? LiveSource.allCases.map(\.rawValue)
            let declared = LiveSource.allCases.filter { names.contains($0.rawValue) }
            guard !declared.isEmpty, declared.map(\.rawValue) == names,
                  selection == nil || selection == declared else { throw LiveSegmentError.incomplete(index) }
            selection = declared
            let expected = declared.map(\.filename)
            guard metadata.sequence == index, metadata.tracks.map(\.file) == expected,
                  metadata.tracks.map(\.source) == names else {
                throw LiveSegmentError.incomplete(index)
            }
            for track in metadata.tracks {
                let file = directory.appendingPathComponent(track.file)
                guard try NativeFiles.digest(file) == track.sha256 else { throw LiveSegmentError.incomplete(index) }
            }
        }
        var quarantined = 0
        for staged in contents where staged.lastPathComponent.hasPrefix("group-") && staged.pathExtension == "part" {
            try fm.moveItem(at: staged, to: root.appendingPathComponent("quarantine-\(UUID().uuidString)"))
            quarantined += 1
        }
        if quarantined > 0 { try NativeFiles.sync(root) }
        return (committed.count, quarantined)
    }

    func enableLiveHealthMonitor(timeout: Double = 6, onFailure: @escaping () -> Void) {
        queue.async {
            self.healthGraceSeconds = timeout
            self.onHealthFailure = onFailure
        }
    }

    func disableLiveHealthMonitor() {
        queue.async { self.healthTimer?.cancel() }
    }

    func begin(at explicitOrigin: Double? = nil) {
        let origin = explicitOrigin ?? (CMClockGetTime(hostClock).seconds + 0.15)
        queue.async { [self] in
            self.timeline = PauseTimeline(origin: origin)
            guard self.onHealthFailure != nil else { return }
            let now = ProcessInfo.processInfo.systemUptime
            self.lastArrival = Dictionary(uniqueKeysWithValues: self.sources.map { ($0, now) })
            let timer = DispatchSource.makeTimerSource(queue: self.queue)
            timer.schedule(deadline: .now() + 1, repeating: 1)
            timer.setEventHandler { [weak self] in
                guard let self, let timeline = self.timeline, self.failure == nil, !self.ending else { return }
                do { try Self.checkDisk(at: self.root, reserve: self.minimumFreeBytes) }
                catch { self.failure = error; return }
                guard timeline.pausedAt == nil else { return }
                let now = ProcessInfo.processInfo.systemUptime
                if let source = self.sources.first(where: { now - (self.lastArrival[$0] ?? now) > self.healthGraceSeconds }) {
                    self.failure = LiveSegmentError.sourceStalled(source)
                }
            }
            self.healthTimer = timer
            timer.resume()
        }
    }

    func pause(at explicitHost: Double? = nil, completion: (() -> Void)? = nil) {
        let now = explicitHost ?? CMClockGetTime(hostClock).seconds
        queue.async {
            defer { completion?() }
            guard var timeline = self.timeline, !self.ending, self.failure == nil,
                  timeline.pause(at: max(now, timeline.origin)) else { return }
            self.timeline = timeline
            self.health.lock()
            self.accepting = false
            self.health.unlock()
            FileHandle.standardOutput.write(Data("LOCALMEET paused\n".utf8))
        }
    }

    func resume(at explicitHost: Double? = nil, completion: (() -> Void)? = nil) {
        let now = explicitHost ?? CMClockGetTime(hostClock).seconds
        queue.async {
            defer { completion?() }
            guard var timeline = self.timeline, !self.ending, self.failure == nil,
                  let pausedAt = timeline.pausedAt, timeline.resume(at: max(now, pausedAt)) else { return }
            self.timeline = timeline
            self.resumeAwaitingSources = Set(self.sources)
            let now = ProcessInfo.processInfo.systemUptime
            self.lastArrival = Dictionary(uniqueKeysWithValues: self.sources.map { ($0, now) })
            self.health.lock()
            self.accepting = true
            self.health.unlock()
            FileHandle.standardOutput.write(Data("LOCALMEET resumed\n".utf8))
        }
    }

    func mark(label: String) {
        let now = CMClockGetTime(hostClock).seconds
        queue.async {
            guard let position = self.timeline?.marker(at: now), !self.ending, self.failure == nil,
                  label.utf8.count <= 256, !label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
            let value: [String: Any] = ["positionUs": position, "label": label]
            if let data = try? JSONSerialization.data(withJSONObject: value) {
                FileHandle.standardOutput.write(Data("LOCALMEET marker ".utf8) + data + Data("\n".utf8))
            }
        }
    }

    func submit(_ source: LiveSource, _ sample: CMSampleBuffer, clock: CMClock?) {
        health.lock()
        let captureEnabled = accepting
        health.unlock()
        guard captureEnabled, sources.contains(source) else { return }
        guard slots.wait(timeout: .now()) == .success else {
            health.lock()
            let firstOverflow = !overflow
            overflow = true
            health.unlock()
            if firstOverflow {
                queue.async { self.failure = self.failure ?? LiveSegmentError.backpressure }
            }
            return
        }
        let pts = clock.map { CMSyncConvertTime(sample.presentationTimeStamp, from: $0, to: hostClock).seconds }
        let validEnd = source.type == .audio ? clock.flatMap { sourceClock -> Double? in
            guard let format = sample.formatDescription,
                  let description = CMAudioFormatDescriptionGetStreamBasicDescription(format),
                  description.pointee.mSampleRate > 0 else { return nil }
            let duration = CMTime(seconds: Double(sample.numSamples) / description.pointee.mSampleRate,
                                  preferredTimescale: 1_000_000_000)
            let converted = CMSyncConvertTime(sample.presentationTimeStamp + duration,
                                              from: sourceClock, to: hostClock).seconds
            return converted.isFinite ? converted : nil
        } : nil
        queue.async {
            defer { self.slots.signal() }
            guard let timeline = self.timeline, !self.ending, self.failure == nil else { return }
            guard let pts, pts.isFinite else {
                self.failure = LiveSegmentError.missingClock(source)
                return
            }
            self.lastArrival[source] = ProcessInfo.processInfo.systemUptime
            guard let projected = timeline.project(pts) else { return }
            let projectedEnd = validEnd.map { $0 - timeline.excludedSeconds }
            // Buffers at a resume can overlap the last accepted pre-pause sample.
            if self.resumeAwaitingSources.contains(source) {
                if let previous = self.acceptedPTS[source], projected <= previous { return }
                if let previousEnd = self.acceptedAudioEnd[source], projected < previousEnd - 0.000001 { return }
            }
            do {
                var adjusted = sample
                if timeline.excludedSeconds > 0, let clock {
                    let logicalHost = CMTime(seconds: projected, preferredTimescale: 1_000_000_000)
                    let projectedSource = CMSyncConvertTime(logicalHost, from: self.hostClock, to: clock)
                    let shift = CMTimeSubtract(sample.presentationTimeStamp, projectedSource).seconds
                    adjusted = try retimeForPause(sample, excludedSeconds: shift)
                }
                try self.write(source, adjusted, pts: projected, validEnd: projectedEnd,
                               index: Int((projected - timeline.origin) / self.groupLength))
                self.acceptedPTS[source] = projected
                self.acceptedAudioEnd[source] = projectedEnd
                self.resumeAwaitingSources.remove(source)
            } catch {
                self.failure = error
            }
        }
    }

    private func write(_ source: LiveSource, _ sample: CMSampleBuffer, pts: Double, validEnd: Double?, index: Int) throws {
        guard index >= nextPublish, index >= (latest[source] ?? 0) else {
            throw LiveSegmentError.incomplete(index)
        }
        let group: LiveGroup
        if let existing = groups[index] {
            group = existing
        } else {
            guard groups.count + finalizing + ready.count < 4 else { throw LiveSegmentError.backpressure }
            let directory = root.appendingPathComponent("group-\(index).part", isDirectory: true)
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
            group = LiveGroup(number: index, directory: directory)
            groups[index] = group
        }
        let writer: FixtureTrack
        if let existing = group.writers[source] {
            writer = existing
        } else {
            writer = try FixtureTrack(url: group.directory.appendingPathComponent(source.filename),
                                      type: source.type, firstSample: sample)
            group.writers[source] = writer
        }
        try writer.append(sample, hostPTS: pts)
        if writer.dropped > 0 { throw LiveSegmentError.backpressure }
        if source.type == .audio, onHealthFailure != nil {
            meters[source, default: AudioMeter()].observe(sample, source: source, pts: pts)
        }
        if group.first[source] == nil { group.first[source] = pts }
        group.last[source] = pts
        if source.type == .audio, let previous = group.validEnd[source], pts - previous > 0.001 {
            group.audioGaps[source, default: []].append(LiveAudioGap(startHostPTS: previous, endHostPTS: pts))
        }
        group.validEnd[source] = validEnd
        latest[source] = index

        if latest.count == sources.count, let watermark = latest.values.min() {
            for previous in groups.keys.sorted() where previous < watermark {
                finalize(index: previous)
            }
        }
    }

    private func finalize(index: Int) {
        guard let group = groups.removeValue(forKey: index) else { return }
        guard group.writers.count == sources.count else {
            if !ending { failure = LiveSegmentError.incomplete(index) }
            return
        }
        finalizing += 1
        let wait = DispatchGroup()
        for writer in group.writers.values {
            wait.enter()
            writer.finish { result in
                self.queue.async {
                    if case let .failure(error) = result {
                        self.failure = self.failure ?? error
                    }
                    wait.leave()
                }
            }
        }
        wait.notify(queue: queue) {
            self.finalizing -= 1
            self.ready[index] = group
            do {
                try self.publishReady()
            } catch {
                self.failure = self.failure ?? error
            }
            self.finishIfPossible()
        }
    }

    private func publishReady() throws {
        guard let epoch = timeline?.origin, failure == nil else { return }
        while let group = ready[nextPublish] {
            let tracks = try sources.map { source in
                guard let first = group.first[source], let last = group.last[source],
                      let writer = group.writers[source], writer.appended > 0 else {
                    throw LiveSegmentError.incomplete(group.number)
                }
                let file = group.directory.appendingPathComponent(source.filename)
                try NativeFiles.sync(file)
                return LiveTrackEntry(source: source.rawValue, file: source.filename, firstHostPTS: first,
                                      lastHostPTS: last, validHostEndPTS: group.validEnd[source], audioGaps: group.audioGaps[source], buffers: writer.appended, sha256: try NativeFiles.digest(file))
            }
            let metadata = LiveSegmentEntry(sequence: group.number, timelineHostZero: epoch,
                                            startSeconds: Double(group.number) * groupLength, tracks: tracks, selectedSources: sources.map(\.rawValue))
            let manifest = group.directory.appendingPathComponent("group.json")
            try JSONEncoder().encode(metadata).write(to: manifest, options: .withoutOverwriting)
            try NativeFiles.sync(manifest)
            try NativeFiles.sync(group.directory)
            let final = root.appendingPathComponent("group-\(group.number)")
            guard renamex_np(group.directory.path, final.path, UInt32(RENAME_EXCL)) == 0 else {
                throw LiveSegmentError.publish(errno)
            }
            try NativeFiles.sync(root)
            ready.removeValue(forKey: nextPublish)
            nextPublish += 1
            if interrupt && nextPublish == 2 && groups[2] != nil {
                FileHandle.standardOutput.write(Data("Injecting SIGKILL after two committed groups.\n".utf8))
                _ = kill(getpid(), SIGKILL)
            }
        }
    }

    func stop(completion: @escaping (Result<Int, Error>) -> Void) {
        queue.async {
            self.ending = true
            self.healthTimer?.cancel()
            self.completion = completion
            self.health.lock()
            let overflowed = self.overflow
            self.health.unlock()
            if overflowed { self.failure = self.failure ?? LiveSegmentError.backpressure }
            let indices = self.groups.keys.sorted()
            for index in indices {
                if index != indices.last && self.groups[index]?.writers.count != self.sources.count {
                    self.failure = self.failure ?? LiveSegmentError.incomplete(index)
                }
                self.finalize(index: index)
            }
            self.finishIfPossible()
        }
    }

    private func finishIfPossible() {
        guard finalizing == 0, let completion else { return }
        self.completion = nil
        if let failure {
            completion(.failure(failure))
        } else if !ready.isEmpty {
            completion(.failure(LiveSegmentError.incomplete(nextPublish)))
        } else {
            completion(.success(nextPublish))
        }
    }
}

/// Peak since the previous report, measured on accepted PCM before AAC encoding.
struct AudioMeter {
    var peak: Float = 0
    var nextReport = 0.0
    var quietSince: Double?
    var heard = false

    static func amplitude(_ sample: CMSampleBuffer) -> Float? {
        guard let description = sample.formatDescription,
              let format = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee,
              format.mFormatID == kAudioFormatLinearPCM, let block = sample.dataBuffer else { return nil }
        var pointer: UnsafeMutablePointer<Int8>?
        var contiguous = 0
        guard CMBlockBufferGetDataPointer(block, atOffset: 0, lengthAtOffsetOut: &contiguous,
                  totalLengthOut: nil, dataPointerOut: &pointer) == noErr, let pointer,
              contiguous == CMBlockBufferGetDataLength(block) else { return nil }
        let bytes = UnsafeRawBufferPointer(start: pointer, count: contiguous)
        var value: Float = 0
        if format.mFormatFlags & kAudioFormatFlagIsFloat != 0 && format.mBitsPerChannel == 32 {
            for x in bytes.bindMemory(to: Float.self) { value = max(value, abs(x)) }
        } else if format.mBitsPerChannel == 16 {
            for x in bytes.bindMemory(to: Int16.self) { value = max(value, abs(Float(x)) / 32768) }
        } else if format.mBitsPerChannel == 32 {
            for x in bytes.bindMemory(to: Int32.self) { value = max(value, abs(Float(x)) / 2147483648) }
        } else { return nil }
        return value
    }

    mutating func observe(_ sample: CMSampleBuffer, source: LiveSource, pts: Double) {
        guard let value = Self.amplitude(sample) else { return }
        peak = max(peak, value)
        if value >= 0.001 {
            heard = true
            quietSince = nil
        } else if quietSince == nil { quietSince = pts }
        guard pts >= nextReport else { return }
        let db = Int(20 * log10(min(1, max(0.00001, peak))))
        let quiet = Int(max(0, pts - (quietSince ?? pts)))
        let line = "LOCALMEET level \(source.rawValue) \(db) \(quiet) \(heard ? 1 : 0)\n"
        FileHandle.standardOutput.write(Data(line.utf8))
        nextReport = pts + 0.12
        peak = 0
    }
}
