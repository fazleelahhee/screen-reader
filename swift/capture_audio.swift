import ScreenCaptureKit
import CoreMedia
import Foundation
import Speech
import AVFoundation

// System/mic audio capture with optional real-time speech recognition.
// Usage: capture_audio <output.wav> [--recognize] [--source system|mic] [--lang en-US]
// Stops when it receives any data on stdin (parent sends newline to stop).
//
// Transcript protocol (stdout, line-buffered):
//   TRANSCRIPT_INTERIM:<text>   — partial result while speaking
//   TRANSCRIPT_FINAL:<text>     — final result when recognition segment ends
//   TRANSCRIPT_ERROR:<reason>   — recognition unavailable, caller should fall back

// ── Speech Recognition Manager ──────────────────────────────────────

class SpeechRecognitionManager {
    private let recognizer: SFSpeechRecognizer
    private var recognitionRequest: SFSpeechAudioBufferRecognitionRequest?
    private var recognitionTask: SFSpeechRecognitionTask?
    private var accumulatedTranscript: String = ""
    private let lock = NSLock()
    private var isRunning = false

    init?(locale: Locale) {
        guard let rec = SFSpeechRecognizer(locale: locale) else {
            fputs("TRANSCRIPT_ERROR:SFSpeechRecognizer not available for locale \(locale.identifier)\n", stdout)
            fflush(stdout)
            return nil
        }
        self.recognizer = rec

        if !rec.isAvailable {
            fputs("TRANSCRIPT_ERROR:Speech recognizer not available\n", stdout)
            fflush(stdout)
            return nil
        }
    }

    func start() -> Bool {
        lock.lock()
        defer { lock.unlock() }

        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        if #available(macOS 15, *) {
            request.requiresOnDeviceRecognition = true
        } else if recognizer.supportsOnDeviceRecognition {
            request.requiresOnDeviceRecognition = true
        }

        recognitionTask = recognizer.recognitionTask(with: request) { [weak self] result, error in
            guard let self = self else { return }

            if let result = result {
                let text = result.bestTranscription.formattedString
                if result.isFinal {
                    self.lock.lock()
                    if !self.accumulatedTranscript.isEmpty {
                        self.accumulatedTranscript += " "
                    }
                    self.accumulatedTranscript += text
                    self.lock.unlock()
                    fputs("TRANSCRIPT_FINAL:\(self.accumulatedTranscript)\n", stdout)
                    fflush(stdout)
                } else {
                    // Combine accumulated + current partial
                    self.lock.lock()
                    let prefix = self.accumulatedTranscript
                    self.lock.unlock()
                    let combined = prefix.isEmpty ? text : "\(prefix) \(text)"
                    fputs("TRANSCRIPT_INTERIM:\(combined)\n", stdout)
                    fflush(stdout)
                }
            }

            if let error = error {
                let nsError = error as NSError
                // Code 1 = recognition ended normally (1-minute limit), restart
                // Code 216 = request was canceled (we stopped it)
                if nsError.code == 1 && nsError.domain == "kAFAssistantErrorDomain" {
                    // 1-minute limit hit, restart recognition
                    self.lock.lock()
                    let currentPartial = self.accumulatedTranscript
                    self.lock.unlock()
                    fputs("Restarting recognition (1-min limit). Accumulated: \(currentPartial.count) chars\n", stderr)
                    self.restartRecognition()
                } else if nsError.code != 216 {
                    fputs("Recognition error: \(error.localizedDescription)\n", stderr)
                }
            }
        }

        recognitionRequest = request
        isRunning = true
        return true
    }

    private func restartRecognition() {
        lock.lock()
        recognitionTask = nil
        recognitionRequest = nil
        lock.unlock()

        // Small delay before restart to avoid rapid cycling
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.1) { [weak self] in
            guard let self = self, self.isRunning else { return }
            let _ = self.start()
        }
    }

    func appendAudioBuffer(_ buffer: AVAudioPCMBuffer) {
        lock.lock()
        let request = recognitionRequest
        lock.unlock()
        request?.append(buffer)
    }

    func stop() -> String {
        lock.lock()
        isRunning = false
        recognitionTask?.cancel()
        recognitionTask = nil
        recognitionRequest?.endAudio()
        recognitionRequest = nil
        let transcript = accumulatedTranscript
        lock.unlock()
        return transcript
    }
}

// ── System Audio Recorder (ScreenCaptureKit) ────────────────────────

class SystemAudioRecorder: NSObject, SCStreamOutput {
    private let fileHandle: FileHandle
    private var bytesWritten: UInt32 = 0
    private let sampleRate: UInt32
    private let channels: UInt16
    private let bitsPerSample: UInt16 = 16
    var speechManager: SpeechRecognitionManager?

    init(outputPath: String, sampleRate: UInt32, channels: UInt16) {
        self.sampleRate = sampleRate
        self.channels = channels
        FileManager.default.createFile(atPath: outputPath, contents: nil)
        self.fileHandle = FileHandle(forWritingAtPath: outputPath)!
        super.init()
        writeWavHeader(dataSize: 0)
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .audio else { return }
        guard CMSampleBufferDataIsReady(sampleBuffer) else { return }

        var blockBuffer: CMBlockBuffer?
        var audioBufferList = AudioBufferList()
        var size = MemoryLayout<AudioBufferList>.size

        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            bufferListSizeNeededOut: &size,
            bufferListOut: &audioBufferList,
            bufferListSize: MemoryLayout<AudioBufferList>.size,
            blockBufferAllocator: nil,
            blockBufferMemoryAllocator: nil,
            flags: 0,
            blockBufferOut: &blockBuffer
        )

        guard status == noErr else { return }

        // ScreenCaptureKit delivers Float32 PCM — convert to Int16 for WAV
        let buffer = audioBufferList.mBuffers
        guard let floatData = buffer.mData?.assumingMemoryBound(to: Float32.self) else { return }
        let frameCount = Int(buffer.mDataByteSize) / MemoryLayout<Float32>.size

        var int16Data = [Int16](repeating: 0, count: frameCount)
        for i in 0..<frameCount {
            let clamped = max(-1.0, min(1.0, floatData[i]))
            int16Data[i] = Int16(clamped * Float32(Int16.max))
        }

        let data = Data(bytes: &int16Data, count: frameCount * MemoryLayout<Int16>.size)
        fileHandle.write(data)
        bytesWritten += UInt32(data.count)

        // Feed audio to speech recognizer if active
        if let sm = speechManager {
            // Convert Float32 buffer to AVAudioPCMBuffer
            guard let format = AVAudioFormat(
                commonFormat: .pcmFormatFloat32,
                sampleRate: Double(sampleRate),
                channels: AVAudioChannelCount(channels),
                interleaved: true
            ) else { return }

            let pcmFrameCount = AVAudioFrameCount(frameCount / Int(channels))
            guard let pcmBuffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: pcmFrameCount) else { return }
            pcmBuffer.frameLength = pcmFrameCount

            if let channelData = pcmBuffer.floatChannelData {
                memcpy(channelData[0], floatData, Int(buffer.mDataByteSize))
            }

            sm.appendAudioBuffer(pcmBuffer)
        }
    }

    func finalizeFile() {
        fileHandle.seek(toFileOffset: 0)
        writeWavHeader(dataSize: bytesWritten)
        fileHandle.closeFile()
        fputs("Wrote \(bytesWritten) bytes of audio data\n", stderr)
    }

    private func writeWavHeader(dataSize: UInt32) {
        var header = Data()
        let byteRate = sampleRate * UInt32(channels) * UInt32(bitsPerSample / 8)
        let blockAlign = channels * (bitsPerSample / 8)

        func appendLE<T: FixedWidthInteger>(_ value: T) {
            withUnsafeBytes(of: value.littleEndian) { header.append(contentsOf: $0) }
        }

        header.append(contentsOf: "RIFF".utf8)
        appendLE(36 + dataSize)
        header.append(contentsOf: "WAVE".utf8)
        header.append(contentsOf: "fmt ".utf8)
        appendLE(UInt32(16))
        appendLE(UInt16(1))
        appendLE(channels)
        appendLE(sampleRate)
        appendLE(byteRate)
        appendLE(blockAlign)
        appendLE(bitsPerSample)
        header.append(contentsOf: "data".utf8)
        appendLE(dataSize)

        fileHandle.write(header)
    }
}

// ── Mic Audio Recorder (AVAudioEngine) ──────────────────────────────

class MicAudioRecorder {
    private let engine = AVAudioEngine()
    private let fileHandle: FileHandle
    private var bytesWritten: UInt32 = 0
    private let targetSampleRate: UInt32
    private let targetChannels: UInt16
    private let bitsPerSample: UInt16 = 16
    var speechManager: SpeechRecognitionManager?
    private var converter: AVAudioConverter?
    private let outputPath: String

    init(outputPath: String, sampleRate: UInt32, channels: UInt16) {
        self.outputPath = outputPath
        self.targetSampleRate = sampleRate
        self.targetChannels = channels
        FileManager.default.createFile(atPath: outputPath, contents: nil)
        self.fileHandle = FileHandle(forWritingAtPath: outputPath)!
        writeWavHeader(dataSize: 0)
    }

    func start() -> Bool {
        let inputNode = engine.inputNode
        let inputFormat = inputNode.outputFormat(forBus: 0)

        guard let targetFormat = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: Double(targetSampleRate),
            channels: AVAudioChannelCount(targetChannels),
            interleaved: false
        ) else {
            fputs("Failed to create target audio format\n", stderr)
            return false
        }

        // Create converter if sample rates differ
        if inputFormat.sampleRate != targetFormat.sampleRate || inputFormat.channelCount != targetFormat.channelCount {
            converter = AVAudioConverter(from: inputFormat, to: targetFormat)
        }

        inputNode.installTap(onBus: 0, bufferSize: 4096, format: inputFormat) { [weak self] buffer, _ in
            guard let self = self else { return }

            let processBuffer: AVAudioPCMBuffer
            if let converter = self.converter {
                guard let converted = AVAudioPCMBuffer(
                    pcmFormat: targetFormat,
                    frameCapacity: AVAudioFrameCount(Double(buffer.frameLength) * targetFormat.sampleRate / inputFormat.sampleRate)
                ) else { return }

                var error: NSError?
                let inputBlock: AVAudioConverterInputBlock = { _, outStatus in
                    outStatus.pointee = .haveData
                    return buffer
                }
                converter.convert(to: converted, error: &error, withInputFrom: inputBlock)
                if let error = error {
                    fputs("Audio conversion error: \(error)\n", stderr)
                    return
                }
                processBuffer = converted
            } else {
                processBuffer = buffer
            }

            // Write Int16 WAV data
            if let channelData = processBuffer.floatChannelData {
                let frameCount = Int(processBuffer.frameLength)
                var int16Data = [Int16](repeating: 0, count: frameCount)
                for i in 0..<frameCount {
                    let clamped = max(-1.0, min(1.0, channelData[0][i]))
                    int16Data[i] = Int16(clamped * Float32(Int16.max))
                }
                let data = Data(bytes: &int16Data, count: frameCount * MemoryLayout<Int16>.size)
                self.fileHandle.write(data)
                self.bytesWritten += UInt32(data.count)
            }

            // Feed to speech recognizer
            if let sm = self.speechManager {
                sm.appendAudioBuffer(processBuffer)
            }
        }

        do {
            try engine.start()
            fputs("Recording microphone audio to \(outputPath)...\n", stderr)
            return true
        } catch {
            fputs("Failed to start AVAudioEngine: \(error.localizedDescription)\n", stderr)
            return false
        }
    }

    func stop() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        finalizeFile()
    }

    private func finalizeFile() {
        fileHandle.seek(toFileOffset: 0)
        writeWavHeader(dataSize: bytesWritten)
        fileHandle.closeFile()
        fputs("Wrote \(bytesWritten) bytes of mic audio data\n", stderr)
    }

    private func writeWavHeader(dataSize: UInt32) {
        var header = Data()
        let byteRate = targetSampleRate * UInt32(targetChannels) * UInt32(bitsPerSample / 8)
        let blockAlign = targetChannels * (bitsPerSample / 8)

        func appendLE<T: FixedWidthInteger>(_ value: T) {
            withUnsafeBytes(of: value.littleEndian) { header.append(contentsOf: $0) }
        }

        header.append(contentsOf: "RIFF".utf8)
        appendLE(36 + dataSize)
        header.append(contentsOf: "WAVE".utf8)
        header.append(contentsOf: "fmt ".utf8)
        appendLE(UInt32(16))
        appendLE(UInt16(1))
        appendLE(targetChannels)
        appendLE(targetSampleRate)
        appendLE(byteRate)
        appendLE(blockAlign)
        appendLE(bitsPerSample)
        header.append(contentsOf: "data".utf8)
        appendLE(dataSize)

        fileHandle.write(header)
    }
}

// ── Argument Parsing ────────────────────────────────────────────────

func parseArgs() -> (outputPath: String, recognize: Bool, source: String, lang: String) {
    var outputPath = "output.wav"
    var recognize = false
    var source = "system"
    var lang = "en-US"

    let args = Array(CommandLine.arguments.dropFirst())
    var positionalDone = false

    var i = 0
    while i < args.count {
        let arg = args[i]
        switch arg {
        case "--recognize":
            recognize = true
        case "--source":
            i += 1
            if i < args.count { source = args[i] }
        case "--lang":
            i += 1
            if i < args.count { lang = args[i] }
        default:
            if !positionalDone && !arg.hasPrefix("--") {
                outputPath = arg
                positionalDone = true
            }
        }
        i += 1
    }

    return (outputPath, recognize, source, lang)
}

// ── Entry point ─────────────────────────────────────────────────────

let config = parseArgs()
let sampleRate: UInt32 = 16000
let channelCount: UInt16 = 1

// Request speech recognition authorization if needed
if config.recognize {
    let authSemaphore = DispatchSemaphore(value: 0)
    var authGranted = false

    SFSpeechRecognizer.requestAuthorization { status in
        authGranted = (status == .authorized)
        if status != .authorized {
            fputs("TRANSCRIPT_ERROR:Speech recognition not authorized (status: \(status.rawValue))\n", stdout)
            fflush(stdout)
        }
        authSemaphore.signal()
    }
    authSemaphore.wait()

    if !authGranted {
        fputs("Speech recognition authorization denied. Will record audio only.\n", stderr)
    }
}

// Initialize speech recognition manager
var speechManager: SpeechRecognitionManager? = nil
if config.recognize {
    let locale = Locale(identifier: config.lang)
    speechManager = SpeechRecognitionManager(locale: locale)
    if let sm = speechManager {
        if !sm.start() {
            fputs("Failed to start speech recognition\n", stderr)
            speechManager = nil
        }
    }
}

// ── Source: system audio ────────────────────────────────────────────

if config.source == "system" {
    let semaphore = DispatchSemaphore(value: 0)
    var captureStream: SCStream?
    var recorder: SystemAudioRecorder?
    var startError: Error?

    Task {
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)

            guard let display = content.displays.first else {
                fputs("Error: No display found\n", stderr)
                exit(1)
            }

            let streamConfig = SCStreamConfiguration()
            streamConfig.capturesAudio = true
            streamConfig.sampleRate = Int(sampleRate)
            streamConfig.channelCount = Int(channelCount)
            streamConfig.excludesCurrentProcessAudio = false

            let filter = SCContentFilter(display: display, excludingWindows: [])
            let stream = SCStream(filter: filter, configuration: streamConfig, delegate: nil)

            let rec = SystemAudioRecorder(outputPath: config.outputPath, sampleRate: sampleRate, channels: channelCount)
            rec.speechManager = speechManager
            try stream.addStreamOutput(rec, type: .audio, sampleHandlerQueue: DispatchQueue(label: "audio.capture"))
            try await stream.startCapture()

            captureStream = stream
            recorder = rec

            fputs("Recording system audio to \(config.outputPath)...\n", stderr)
            semaphore.signal()
        } catch {
            startError = error
            semaphore.signal()
        }
    }

    semaphore.wait()

    if let err = startError {
        fputs("Error starting capture: \(err.localizedDescription)\n", stderr)
        exit(1)
    }

    // Wait for parent to signal stop
    let _ = FileHandle.standardInput.availableData

    // Stop speech recognition and emit final transcript
    if let sm = speechManager {
        let finalTranscript = sm.stop()
        if !finalTranscript.isEmpty {
            fputs("TRANSCRIPT_FINAL:\(finalTranscript)\n", stdout)
            fflush(stdout)
        }
    }

    // Stop capture and finalize
    let stopSemaphore = DispatchSemaphore(value: 0)
    Task {
        do {
            try await captureStream?.stopCapture()
        } catch {
            fputs("Error stopping capture: \(error.localizedDescription)\n", stderr)
        }
        recorder?.finalizeFile()
        stopSemaphore.signal()
    }
    stopSemaphore.wait()

} else {
    // ── Source: microphone ──────────────────────────────────────────

    let micRecorder = MicAudioRecorder(outputPath: config.outputPath, sampleRate: sampleRate, channels: channelCount)
    micRecorder.speechManager = speechManager

    if !micRecorder.start() {
        fputs("Failed to start mic recording\n", stderr)
        exit(1)
    }

    // Wait for parent to signal stop
    let _ = FileHandle.standardInput.availableData

    // Stop speech recognition and emit final transcript
    if let sm = speechManager {
        let finalTranscript = sm.stop()
        if !finalTranscript.isEmpty {
            fputs("TRANSCRIPT_FINAL:\(finalTranscript)\n", stdout)
            fflush(stdout)
        }
    }

    micRecorder.stop()
}

fputs("Done.\n", stderr)
