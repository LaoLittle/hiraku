import UIKit

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private weak var gameController: GameViewController?

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }
        let controller = GameViewController()
        self.gameController = controller

        let window = UIWindow(windowScene: windowScene)
        window.backgroundColor = .black
        window.rootViewController = controller
        window.makeKeyAndVisible()
        self.window = window

        if let url = connectionOptions.urlContexts.first?.url {
            controller.handleIncomingURL(url)
        }
    }

    func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) {
        if let url = URLContexts.first?.url {
            gameController?.handleIncomingURL(url)
        }
    }

    func sceneWillResignActive(_ scene: UIScene) {
        gameController?.handleWillResignActive()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        gameController?.handleDidEnterBackground()
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        gameController?.handleWillEnterForeground()
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        gameController?.handleDidBecomeActive()
    }
}
