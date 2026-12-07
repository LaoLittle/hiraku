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

final class GameViewController: UIViewController, UIDocumentPickerDelegate {
    private var metalView: MetalView?
    private var displayLink: CADisplayLink?
    private var rustApp: OpaquePointer?
    private var isBackgrounded = false
    private var pendingIncomingURL: URL?
    private var activeSecurityScopedURL: URL?

    private let launcherStack = UIStackView()
    private let localPackagesStack = UIStackView()
    private let statusLabel = UILabel()
    private let pickButton = UIButton(type: .system)

    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        configureAudioSession()
        buildLauncherUI()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if rustApp != nil { return }
        if let incoming = pendingIncomingURL {
            pendingIncomingURL = nil
            launchSelectedURL(incoming)
            return
        }
        refreshLauncher(message: "Select an .hdp package to launch.")
    }

    deinit {
        teardownEngine()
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

    private func buildLauncherUI() {
        launcherStack.axis = .vertical
        launcherStack.alignment = .center
        launcherStack.spacing = 14
        launcherStack.translatesAutoresizingMaskIntoConstraints = false
        launcherStack.isHidden = true

        let titleLabel = UILabel()
        titleLabel.text = "Hiraku"
        titleLabel.textColor = .white
        titleLabel.font = .systemFont(ofSize: 28, weight: .semibold)

        statusLabel.textColor = UIColor(white: 0.78, alpha: 1)
        statusLabel.font = .systemFont(ofSize: 15)
        statusLabel.numberOfLines = 0
        statusLabel.textAlignment = .center

        localPackagesStack.axis = .vertical
        localPackagesStack.alignment = .fill
        localPackagesStack.spacing = 10

        var config = UIButton.Configuration.filled()
        config.title = "Choose .hdp from Files..."
        config.cornerStyle = .medium
        pickButton.configuration = config
        pickButton.addTarget(self, action: #selector(openDocumentPicker), for: .touchUpInside)

        launcherStack.addArrangedSubview(titleLabel)
        launcherStack.addArrangedSubview(statusLabel)
        launcherStack.addArrangedSubview(localPackagesStack)
        launcherStack.addArrangedSubview(pickButton)

        view.addSubview(launcherStack)
        NSLayoutConstraint.activate([
            launcherStack.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            launcherStack.centerYAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerYAnchor),
            launcherStack.leadingAnchor.constraint(greaterThanOrEqualTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 32),
            launcherStack.trailingAnchor.constraint(lessThanOrEqualTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -32),
        ])
    }

    private func documentsDirectory() -> URL {
        FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
    }

    private func discoverLocalHdps() -> [URL] {
        let docs = documentsDirectory()
        var found: [URL] = []
        let defaultMain = docs.appendingPathComponent("assets/main.hdp")
        if FileManager.default.fileExists(atPath: defaultMain.path) {
            found.append(defaultMain)
        }
        if let entries = try? FileManager.default.contentsOfDirectory(
            at: docs,
            includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles]
        ) {
            let topLevel = entries
                .filter { $0.pathExtension.lowercased() == "hdp" }
                .sorted { $0.lastPathComponent < $1.lastPathComponent }
            found.append(contentsOf: topLevel)
        }
        return found
    }

    private func refreshLauncher(message: String) {
        statusLabel.text = message
        for subview in localPackagesStack.arrangedSubviews {
            localPackagesStack.removeArrangedSubview(subview)
            subview.removeFromSuperview()
        }
        for url in discoverLocalHdps() {
            var config = UIButton.Configuration.tinted()
            config.title = url.lastPathComponent
            config.cornerStyle = .medium
            let button = UIButton(configuration: config, primaryAction: UIAction { [weak self] _ in
                self?.launchSelectedURL(url)
            })
            localPackagesStack.addArrangedSubview(button)
        }
        localPackagesStack.isHidden = localPackagesStack.arrangedSubviews.isEmpty
        launcherStack.isHidden = false
    }

    @objc private func openDocumentPicker() {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [UTType.data], asCopy: false)
        picker.delegate = self
        picker.allowsMultipleSelection = false
        present(picker, animated: true)
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else { return }
        launchSelectedURL(url)
    }

    func handleIncomingURL(_ url: URL) {
        if !isViewLoaded || view.window == nil {
            pendingIncomingURL = url
            return
        }
        launchSelectedURL(url)
    }

    private func launchSelectedURL(_ url: URL) {
        guard url.pathExtension.lowercased() == "hdp" else {
            refreshLauncher(message: "Please select a valid .hdp package file.")
            return
        }
        if rustApp != nil {
            teardownEngine()
        }
        if url.startAccessingSecurityScopedResource() {
            activeSecurityScopedURL = url
        }
        startEngine(hdpURL: url)
    }

    private func startEngine(hdpURL: URL) {
        launcherStack.isHidden = true

        let metal = MetalView(frame: view.bounds)
        metal.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.insertSubview(metal, at: 0)
        view.layoutIfNeeded()
        self.metalView = metal

        let metrics = metal.currentDrawableMetrics()
        let dataDir = documentsDirectory().path
        let hdpPath = hdpURL.path
        let viewPtr = Unmanaged.passUnretained(metal).toOpaque()
        let vcPtr = Unmanaged.passUnretained(self).toOpaque()

        let created = dataDir.withCString { dataDirCStr in
            hdpPath.withCString { hdpCStr in
                hiraku_ios_create(
                    viewPtr,
                    vcPtr,
                    metrics.widthPx,
                    metrics.heightPx,
                    metrics.scale,
                    dataDirCStr,
                    hdpCStr,
                    vcPtr,
                    hirakuWakeTrampoline
                )
            }
        }

        guard let created else {
            teardownEngine()
            refreshLauncher(message: "Failed to initialize Hiraku Metal runtime.")
            return
        }
        self.rustApp = created

        metal.onLayoutChange = { [weak self] widthPx, heightPx, scale in
            guard let self, let app = self.rustApp else { return }
            hiraku_ios_resize(app, widthPx, heightPx, scale)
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
        if let scoped = activeSecurityScopedURL {
            scoped.stopAccessingSecurityScopedResource()
            activeSecurityScopedURL = nil
        }
        metalView?.removeFromSuperview()
        metalView = nil
    }

    func wakeDisplayLink() {
        guard !isBackgrounded, rustApp != nil else { return }
        if displayLink?.isPaused == true {
            displayLink?.isPaused = false
        }
    }

    @objc private func tick() {
        guard !isBackgrounded, let app = rustApp else {
            displayLink?.isPaused = true
            return
        }
        let keepRunning = hiraku_ios_tick(app)
        if !keepRunning {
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
