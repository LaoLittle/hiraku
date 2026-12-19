import AVFoundation
import QuartzCore
import UIKit
import UniformTypeIdentifiers

private func hirakuWakeTrampoline(_ ctx: UnsafeMutableRawPointer?) {
    guard let ctx else { return }
    let controller = Unmanaged<GameViewController>.fromOpaque(ctx).takeUnretainedValue()
    DispatchQueue.main.async { [weak controller] in
        controller?.wakeDisplayLink()
    }
}

private func hirakuPickHdpTrampoline(_ ctx: UnsafeMutableRawPointer?, _ intent: UInt8) {
    guard let ctx else { return }
    let controller = Unmanaged<GameViewController>.fromOpaque(ctx).takeUnretainedValue()
    DispatchQueue.main.async { [weak controller] in
        controller?.presentHdpPicker(intent: intent)
    }
}

final class GameViewController: UIViewController, UIDocumentPickerDelegate {
    private enum PickerStep {
        case mainFile(intent: UInt8)
        case continuationFolder(intent: UInt8, mainName: String, volumeCount: Int)
    }

    private var metalView: MetalView?
    private var displayLink: CADisplayLink?
    private var rustApp: OpaquePointer?
    private var isBackgrounded = false
    private var pendingWake = false
    private var pendingIncomingURL: URL?
    private var activeSecurityScopedURL: URL?
    private var activePickerStep: PickerStep?

    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        configureAudioSession()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if rustApp != nil { return }
        if let incoming = pendingIncomingURL {
            pendingIncomingURL = nil
            launchIncomingURL(incoming)
            return
        }
        startEngine(hdpURL: nil)
    }

    override func viewSafeAreaInsetsDidChange() {
        super.viewSafeAreaInsetsDidChange()
        forwardSafeAreaInsets()
    }

    deinit {
        MainActor.assumeIsolated { teardownEngine() }
    }

    private func configureAudioSession() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .default, options: [])
        try? session.setActive(true)
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleAudioInterruption(_:)),
            name: AVAudioSession.interruptionNotification,
            object: session
        )
    }

    @objc private func handleAudioInterruption(_ notification: Notification) {
        guard let info = notification.userInfo,
              let typeValue = info[AVAudioSessionInterruptionTypeKey] as? UInt,
              let type = AVAudioSession.InterruptionType(rawValue: typeValue)
        else { return }
        if type == .ended {
            try? AVAudioSession.sharedInstance().setActive(true)
            wakeDisplayLink()
        }
    }

    private func documentsDirectory() -> URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    }

    private func forwardSafeAreaInsets() {
        guard let app = rustApp else { return }
        let insets = view.safeAreaInsets
        hiraku_ios_set_safe_area(
            app,
            Float(insets.top),
            Float(insets.right),
            Float(insets.bottom),
            Float(insets.left)
        )
        wakeDisplayLink()
    }

    private func replaceSecurityScopedURL(_ url: URL?) {
        if let previous = activeSecurityScopedURL {
            previous.stopAccessingSecurityScopedResource()
            activeSecurityScopedURL = nil
        }
        if let url, url.startAccessingSecurityScopedResource() {
            activeSecurityScopedURL = url
        }
    }

    func handleIncomingURL(_ url: URL) {
        if !isViewLoaded || view.window == nil {
            pendingIncomingURL = url
            return
        }
        launchIncomingURL(url)
    }

    private func launchIncomingURL(_ url: URL) {
        guard url.pathExtension.lowercased() == "hdp" else {
            if let app = rustApp {
                reportPickError(app: app, message: "Please select a main .hdp package file.")
            }
            return
        }
        if rustApp == nil {
            replaceSecurityScopedURL(url)
            startEngine(hdpURL: url)
            return
        }
        handlePickedMainFile(url: url, intent: UInt8(HIRAKU_PICK_OPEN))
    }

    func presentHdpPicker(intent: UInt8) {
        activePickerStep = .mainFile(intent: intent)
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [UTType.data], asCopy: false)
        picker.delegate = self
        picker.allowsMultipleSelection = false
        present(picker, animated: true)
    }

    private func presentFolderPicker(intent: UInt8, mainName: String, volumeCount: Int) {
        activePickerStep = .continuationFolder(intent: intent, mainName: mainName, volumeCount: volumeCount)
        let alert = UIAlertController(
            title: "Multi-Volume Package",
            message: "\(mainName) has \(volumeCount) volumes. Select the folder containing \(mainName) and its continuation volumes (.001, .002, ...).",
            preferredStyle: .alert
        )
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
            self?.activePickerStep = nil
            if let app = self?.rustApp {
                hiraku_ios_on_hdp_pick_cancelled(app)
                self?.wakeDisplayLink()
            }
        })
        alert.addAction(UIAlertAction(title: "Select Folder", style: .default) { [weak self] _ in
            guard let self else { return }
            let picker = UIDocumentPickerViewController(forOpeningContentTypes: [UTType.folder], asCopy: false)
            picker.delegate = self
            picker.allowsMultipleSelection = false
            self.present(picker, animated: true)
        })
        present(alert, animated: true)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        activePickerStep = nil
        if let app = rustApp {
            hiraku_ios_on_hdp_pick_cancelled(app)
            wakeDisplayLink()
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first, let step = activePickerStep else {
            activePickerStep = nil
            if let app = rustApp {
                hiraku_ios_on_hdp_pick_cancelled(app)
                wakeDisplayLink()
            }
            return
        }
        activePickerStep = nil

        switch step {
        case .mainFile(let intent):
            handlePickedMainFile(url: url, intent: intent)
        case .continuationFolder(let intent, let mainName, let volumeCount):
            handlePickedFolder(folderURL: url, intent: intent, mainName: mainName, volumeCount: volumeCount)
        }
    }

    private func handlePickedMainFile(url: URL, intent: UInt8) {
        guard let app = rustApp else { return }
        let mainName = url.lastPathComponent
        guard mainName.lowercased().hasSuffix(".hdp") else {
            reportPickError(app: app, message: "Select the main .hdp file, not a continuation volume.")
            return
        }

        let accessed = url.startAccessingSecurityScopedResource()
        let count = Int(url.path.withCString { hiraku_ios_hdp_volume_count($0) })
        if count <= 0 {
            if accessed { url.stopAccessingSecurityScopedResource() }
            reportPickError(app: app, message: "Selected file is not a valid HDP main volume.")
            return
        }

        if count == 1 {
            if let previous = activeSecurityScopedURL, previous != url {
                previous.stopAccessingSecurityScopedResource()
            }
            activeSecurityScopedURL = accessed ? url : nil
            deliverPickedVolumes(app: app, intent: intent, displayName: mainName, paths: [url.path])
        } else {
            if accessed { url.stopAccessingSecurityScopedResource() }
            presentFolderPicker(intent: intent, mainName: mainName, volumeCount: count)
        }
    }

    private func handlePickedFolder(folderURL: URL, intent: UInt8, mainName: String, volumeCount: Int) {
        guard let app = rustApp else { return }
        replaceSecurityScopedURL(folderURL)

        var paths: [String] = []
        paths.reserveCapacity(volumeCount)
        for index in 0..<volumeCount {
            let fileName = index == 0 ? mainName : String(format: "%@.%03d", mainName, index)
            let fileURL = folderURL.appendingPathComponent(fileName)
            guard FileManager.default.fileExists(atPath: fileURL.path) else {
                reportPickError(app: app, message: "Missing volume in selected folder: \(fileName)")
                return
            }
            paths.append(fileURL.path)
        }

        deliverPickedVolumes(app: app, intent: intent, displayName: mainName, paths: paths)
    }

    private func deliverPickedVolumes(app: OpaquePointer, intent: UInt8, displayName: String, paths: [String]) {
        let duplicated = paths.map { strdup($0) }
        defer { duplicated.forEach { if let p = $0 { free(p) } } }
        let constPtrs: [UnsafePointer<CChar>?] = duplicated.map { $0.map { UnsafePointer($0) } }
        displayName.withCString { nameCStr in
            constPtrs.withUnsafeBufferPointer { buf in
                hiraku_ios_on_hdp_picked(
                    app,
                    intent,
                    nameCStr,
                    buf.baseAddress,
                    UInt32(paths.count)
                )
            }
        }
        wakeDisplayLink()
    }

    private func reportPickError(app: OpaquePointer, message: String) {
        message.withCString { cstr in
            hiraku_ios_on_hdp_pick_error(app, cstr)
        }
        wakeDisplayLink()
    }

    private func startEngine(hdpURL: URL?) {
        let metal = MetalView(frame: view.bounds)
        metal.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.insertSubview(metal, at: 0)
        view.layoutIfNeeded()
        self.metalView = metal

        let metrics = metal.currentDrawableMetrics()
        let dataDir = documentsDirectory().path
        let viewPtr = Unmanaged.passUnretained(metal).toOpaque()
        let vcPtr = Unmanaged.passUnretained(self).toOpaque()

        let created: OpaquePointer? = dataDir.withCString { dataDirCStr in
            if let hdpPath = hdpURL?.path {
                return hdpPath.withCString { hdpCStr in
                    hiraku_ios_create(
                        viewPtr,
                        vcPtr,
                        metrics.widthPx,
                        metrics.heightPx,
                        metrics.scale,
                        dataDirCStr,
                        hdpCStr,
                        vcPtr,
                        hirakuWakeTrampoline,
                        hirakuPickHdpTrampoline
                    )
                }
            } else {
                return hiraku_ios_create(
                    viewPtr,
                    vcPtr,
                    metrics.widthPx,
                    metrics.heightPx,
                    metrics.scale,
                    dataDirCStr,
                    nil,
                    vcPtr,
                    hirakuWakeTrampoline,
                    hirakuPickHdpTrampoline
                )
            }
        }

        guard let created else {
            teardownEngine()
            return
        }
        self.rustApp = created
        forwardSafeAreaInsets()

        metal.onLayoutChange = { [weak self] widthPx, heightPx, scale in
            guard let self, let app = self.rustApp else { return }
            hiraku_ios_resize(app, widthPx, heightPx, scale)
            self.forwardSafeAreaInsets()
            self.wakeDisplayLink()
        }
        metal.onTouch = { [weak self] id, phase, x, y in
            guard let self, let app = self.rustApp else { return }
            hiraku_ios_touch(app, id, phase, x, y)
            self.wakeDisplayLink()
        }

        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.displayLink = link
    }

    private func teardownEngine() {
        displayLink?.invalidate()
        displayLink = nil
        if let app = rustApp {
            hiraku_ios_destroy(app)
            rustApp = nil
        }
        replaceSecurityScopedURL(nil)
        metalView?.removeFromSuperview()
        metalView = nil
    }

    func wakeDisplayLink() {
        guard !isBackgrounded, rustApp != nil else { return }
        pendingWake = true
        if displayLink?.isPaused == true {
            displayLink?.isPaused = false
        }
    }

    @objc private func tick() {
        guard !isBackgrounded, let app = rustApp else {
            pendingWake = false
            displayLink?.isPaused = true
            return
        }
        pendingWake = false
        let keepRunning = hiraku_ios_tick(app)
        if !keepRunning && !pendingWake {
            displayLink?.isPaused = true
        }
    }

    func handleWillResignActive() {
        guard let app = rustApp else { return }
        hiraku_ios_set_focused(app, false)
        hiraku_ios_set_lifecycle(app, UInt8(HIRAKU_LIFECYCLE_WILL_SUSPEND))
        // Process focus/suspend synchronously while still foreground-permitted.
        _ = hiraku_ios_tick(app)
        displayLink?.isPaused = true
    }

    func handleDidEnterBackground() {
        isBackgrounded = true
        displayLink?.isPaused = true
        if let app = rustApp {
            hiraku_ios_set_lifecycle(app, UInt8(HIRAKU_LIFECYCLE_SUSPENDED))
        }
    }

    func handleWillEnterForeground() {
        isBackgrounded = false
        if let app = rustApp {
            hiraku_ios_set_lifecycle(app, UInt8(HIRAKU_LIFECYCLE_WILL_RESUME))
            wakeDisplayLink()
        }
    }

    func handleDidBecomeActive() {
        isBackgrounded = false
        try? AVAudioSession.sharedInstance().setActive(true)
        if let app = rustApp {
            hiraku_ios_set_lifecycle(app, UInt8(HIRAKU_LIFECYCLE_RUNNING))
            hiraku_ios_set_focused(app, true)
            wakeDisplayLink()
        }
    }
}
