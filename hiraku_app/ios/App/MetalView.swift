import QuartzCore
import UIKit

final class MetalView: UIView {
    override class var layerClass: AnyClass {
        CAMetalLayer.self
    }

    var onLayoutChange: ((UInt32, UInt32, Float) -> Void)?
    var onTouch: ((UInt64, UInt8, Float, Float) -> Void)?

    private var nextTouchId: UInt64 = 1
    private var activeTouchIds: [ObjectIdentifier: UInt64] = [:]
    private var lastWidthPx: UInt32 = 0
    private var lastHeightPx: UInt32 = 0
    private var lastScale: Float = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        configure()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        configure()
    }

    private func configure() {
        isMultipleTouchEnabled = true
        isOpaque = true
        backgroundColor = .black
        updateScaleFactor()
    }

    func currentDrawableMetrics() -> (widthPx: UInt32, heightPx: UInt32, scale: Float) {
        let scale = resolvedScale()
        let widthPx = max(UInt32((bounds.width * CGFloat(scale)).rounded()), 1)
        let heightPx = max(UInt32((bounds.height * CGFloat(scale)).rounded()), 1)
        return (widthPx, heightPx, scale)
    }

    private func resolvedScale() -> Float {
        let scale = traitCollection.displayScale
        if scale > 0 {
            return Float(scale)
        }
        if let screenScale = window?.windowScene?.screen.scale, screenScale > 0 {
            return Float(screenScale)
        }
        return 2.0
    }

    private func updateScaleFactor() {
        let scale = CGFloat(resolvedScale())
        if contentScaleFactor != scale {
            contentScaleFactor = scale
        }
        if let metalLayer = layer as? CAMetalLayer {
            metalLayer.contentsScale = scale
            metalLayer.drawableSize = CGSize(
                width: max(bounds.width * scale, 1),
                height: max(bounds.height * scale, 1)
            )
        }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateScaleFactor()
        notifyLayoutIfChanged()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        updateScaleFactor()
        notifyLayoutIfChanged()
    }

    override func traitCollectionDidChange(_ previousTraitCollection: UITraitCollection?) {
        super.traitCollectionDidChange(previousTraitCollection)
        updateScaleFactor()
        notifyLayoutIfChanged()
    }

    private func notifyLayoutIfChanged() {
        guard bounds.width > 0, bounds.height > 0 else { return }
        let metrics = currentDrawableMetrics()
        if metrics.widthPx != lastWidthPx || metrics.heightPx != lastHeightPx || abs(metrics.scale - lastScale) > 1e-4 {
            lastWidthPx = metrics.widthPx
            lastHeightPx = metrics.heightPx
            lastScale = metrics.scale
            onLayoutChange?(metrics.widthPx, metrics.heightPx, metrics.scale)
        }
    }

    private func touchId(for touch: UITouch, create: Bool) -> UInt64? {
        let key = ObjectIdentifier(touch)
        if let existing = activeTouchIds[key] {
            return existing
        }
        guard create else { return nil }
        let id = nextTouchId
        nextTouchId &+= 1
        if nextTouchId == 0 { nextTouchId = 1 }
        activeTouchIds[key] = id
        return id
    }

    private func forward(_ touches: Set<UITouch>, phase: UInt8, create: Bool, remove: Bool) {
        for touch in touches {
            guard let id = touchId(for: touch, create: create) else { continue }
            let pt = touch.location(in: self)
            onTouch?(id, phase, Float(pt.x), Float(pt.y))
            if remove {
                activeTouchIds.removeValue(forKey: ObjectIdentifier(touch))
            }
        }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        forward(touches, phase: UInt8(HIRAKU_TOUCH_STARTED), create: true, remove: false)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        forward(touches, phase: UInt8(HIRAKU_TOUCH_MOVED), create: false, remove: false)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        forward(touches, phase: UInt8(HIRAKU_TOUCH_ENDED), create: false, remove: true)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        forward(touches, phase: UInt8(HIRAKU_TOUCH_CANCELED), create: false, remove: true)
    }
}
