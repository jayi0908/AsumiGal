import Foundation
import ScreenCaptureKit
import CoreMedia
import CoreGraphics
import AudioToolbox

@_silgen_name("asumigal_on_sck_audio_frames")
func asumigal_on_sck_audio_frames(
    _ frames: UnsafePointer<Float>,
    _ frameCount: Int32,
    _ sampleRate: Int32
)

@_silgen_name("asumigal_on_sck_stream_stopped")
func asumigal_on_sck_stream_stopped()

@available(macOS 13.0, *)
private final class GameAudioStreamManager: NSObject, SCStreamOutput, SCStreamDelegate {
    static let shared = GameAudioStreamManager()

    private let lock = NSLock()
    private let audioQueue = DispatchQueue(
        label: "com.jayi0908.asumigal.sck.audio",
        qos: .userInteractive
    )
    private var stream: SCStream?
    private var active: Bool = false
    private var starting: Bool = false

    func isCapturing() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return active || starting
    }

    func start(windowID: UInt32, pids: [Int32], ownerHint: String) -> Int32 {
        lock.lock()
        if active || starting {
            lock.unlock()
            return 1
        }
        starting = true
        lock.unlock()

        Task.detached(priority: .userInitiated) { [weak self] in
            guard let self else { return }
            do {
                let content = try await SCShareableContent.excludingDesktopWindows(
                    false,
                    onScreenWindowsOnly: false
                )
                guard let mainDisplay = content.displays.first else {
                    self.markStopped()
                    return
                }

                var matchedApps: [SCRunningApplication] = []
                var seenPids = Set<pid_t>()

                if windowID != 0 {
                    if let win = content.windows.first(where: { $0.windowID == CGWindowID(windowID) }),
                       let ownerApp = win.owningApplication,
                       ownerApp.applicationName.caseInsensitiveCompare("AsumiGal") != .orderedSame {
                        if seenPids.insert(ownerApp.processID).inserted {
                            matchedApps.append(ownerApp)
                        }
                    }
                }

                if !pids.isEmpty {
                    let pidSet = Set(pids.map { pid_t($0) })
                    for app in content.applications where pidSet.contains(app.processID) {
                        if app.applicationName.caseInsensitiveCompare("AsumiGal") == .orderedSame {
                            continue
                        }
                        if seenPids.insert(app.processID).inserted {
                            matchedApps.append(app)
                        }
                    }
                }

                if matchedApps.isEmpty && !ownerHint.isEmpty {
                    for app in content.applications {
                        if app.applicationName.caseInsensitiveCompare("AsumiGal") == .orderedSame {
                            continue
                        }
                        if app.applicationName.localizedCaseInsensitiveContains(ownerHint) {
                            if seenPids.insert(app.processID).inserted {
                                matchedApps.append(app)
                            }
                        }
                    }
                }

                guard !matchedApps.isEmpty else {
                    self.markStopped()
                    return
                }

                // 使用 excludingApplications 代替 including，避免 macOS 14/15 在游戏窗口左上角替换交通灯挂载录制角标，同时只采集目标游戏音频
                let excludedApps = content.applications.filter { !seenPids.contains($0.processID) }
                let filter = SCContentFilter(
                    display: mainDisplay,
                    excludingApplications: excludedApps,
                    exceptingWindows: []
                )

                let cfg = SCStreamConfiguration()
                cfg.capturesAudio = true
                cfg.excludesCurrentProcessAudio = true
                cfg.sampleRate = 48000
                cfg.channelCount = 2
                // 最小化视频帧开销（仅需音频流）
                cfg.width = 2
                cfg.height = 2
                cfg.minimumFrameInterval = CMTime(value: 1, timescale: 1)

                let newStream = SCStream(filter: filter, configuration: cfg, delegate: self)
                try newStream.addStreamOutput(self, type: .audio, sampleHandlerQueue: self.audioQueue)
                try await newStream.startCapture()

                if !self.finishStart(newStream) {
                    try? await newStream.stopCapture()
                    return
                }
            } catch {
                self.markStopped()
            }
        }
        return 1
    }

    func stop() {
        lock.lock()
        let oldStream = stream
        stream = nil
        active = false
        starting = false
        lock.unlock()

        if let s = oldStream {
            Task.detached(priority: .utility) {
                try? await s.stopCapture()
            }
        }
    }

    private func finishStart(_ newStream: SCStream) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if !starting {
            return false
        }
        stream = newStream
        active = true
        starting = false
        return true
    }

    private func markStopped() {
        lock.lock()
        stream = nil
        active = false
        starting = false
        lock.unlock()
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        markStopped()
        asumigal_on_sck_stream_stopped()
    }

    func stream(
        _ stream: SCStream,
        didOutputSampleBuffer sampleBuffer: CMSampleBuffer,
        of outputType: SCStreamOutputType
    ) {
        guard outputType == .audio, CMSampleBufferDataIsReady(sampleBuffer) else {
            return
        }
        let numSamples = CMSampleBufferGetNumSamples(sampleBuffer)
        guard numSamples > 0 else { return }

        var sampleRate: Int32 = 48000
        if let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer),
           let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(formatDesc) {
            let sr = asbdPtr.pointee.mSampleRate
            if sr > 8000 && sr < 192000 {
                sampleRate = Int32(sr.rounded())
            }
        }

        // 查询 AudioBufferList 所需字节大小，支持 1~8 声道 planar/interleaved
        var bufferListSizeNeeded: Int = 0
        let sizeStatus = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: &bufferListSizeNeeded,
            bufferListOut: nil,
            bufferListSize: 0,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: 0,
            blockBufferOut: nil
        )
        guard sizeStatus == noErr || sizeStatus == kCMSampleBufferError_BufferHasNoSampleSizes,
              bufferListSizeNeeded > 0 else {
            return
        }

        let rawPtr = UnsafeMutableRawPointer.allocate(
            byteCount: bufferListSizeNeeded,
            alignment: MemoryLayout<AudioBufferList>.alignment
        )
        defer { rawPtr.deallocate() }

        let ablPtr = rawPtr.bindMemory(to: AudioBufferList.self, capacity: 1)
        var blockBuffer: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: nil,
            bufferListOut: ablPtr,
            bufferListSize: bufferListSizeNeeded,
            blockBufferAllocator: kCFAllocatorDefault,
            blockBufferMemoryAllocator: kCFAllocatorDefault,
            flags: UInt32(kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment),
            blockBufferOut: &blockBuffer
        )
        guard status == noErr else { return }
        _ = blockBuffer

        let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
        guard !buffers.isEmpty else { return }

        var interleaved = [Float](repeating: 0, count: numSamples * 2)

        if buffers.count >= 2 {
            // Non-interleaved (planar) stereo Float32
            guard let lRaw = buffers[0].mData, let rRaw = buffers[1].mData else { return }
            let lCount = Int(buffers[0].mDataByteSize) / MemoryLayout<Float>.size
            let rCount = Int(buffers[1].mDataByteSize) / MemoryLayout<Float>.size
            let frames = min(numSamples, min(lCount, rCount))
            guard frames > 0 else { return }
            let lPtr = lRaw.assumingMemoryBound(to: Float.self)
            let rPtr = rRaw.assumingMemoryBound(to: Float.self)
            for i in 0..<frames {
                interleaved[i * 2] = lPtr[i]
                interleaved[i * 2 + 1] = rPtr[i]
            }
            interleaved.withUnsafeBufferPointer { buf in
                if let base = buf.baseAddress {
                    asumigal_on_sck_audio_frames(base, Int32(frames), sampleRate)
                }
            }
        } else {
            // Single buffer: mono or interleaved stereo/multi-channel Float32
            let b0 = buffers[0]
            guard let raw = b0.mData else { return }
            let ch = max(1, Int(b0.mNumberChannels))
            let totalFloats = Int(b0.mDataByteSize) / MemoryLayout<Float>.size
            let frames = min(numSamples, totalFloats / ch)
            guard frames > 0 else { return }
            let ptr = raw.assumingMemoryBound(to: Float.self)
            if ch == 1 {
                for i in 0..<frames {
                    let s = ptr[i]
                    interleaved[i * 2] = s
                    interleaved[i * 2 + 1] = s
                }
            } else {
                for i in 0..<frames {
                    interleaved[i * 2] = ptr[i * ch]
                    interleaved[i * 2 + 1] = ptr[i * ch + 1]
                }
            }
            interleaved.withUnsafeBufferPointer { buf in
                if let base = buf.baseAddress {
                    asumigal_on_sck_audio_frames(base, Int32(frames), sampleRate)
                }
            }
        }
    }
}

@_cdecl("sck_start_game_audio_capture")
public func sck_start_game_audio_capture(
    _ windowID: UInt32,
    _ pidsPtr: UnsafePointer<Int32>?,
    _ pidsLen: Int32,
    _ ownerUtf8: UnsafePointer<CChar>?
) -> Int32 {
    guard #available(macOS 13.0, *) else {
        return 0
    }
    var pids: [Int32] = []
    if let p = pidsPtr, pidsLen > 0 {
        pids = Array(UnsafeBufferPointer(start: p, count: Int(pidsLen)))
    }
    let owner = ownerUtf8.map { String(cString: $0) } ?? ""
    return GameAudioStreamManager.shared.start(windowID: windowID, pids: pids, ownerHint: owner)
}

@_cdecl("sck_stop_game_audio_capture")
public func sck_stop_game_audio_capture() {
    if #available(macOS 13.0, *) {
        GameAudioStreamManager.shared.stop()
    }
}

@_cdecl("sck_is_capturing")
public func sck_is_capturing() -> Int32 {
    if #available(macOS 13.0, *) {
        return GameAudioStreamManager.shared.isCapturing() ? 1 : 0
    }
    return 0
}
