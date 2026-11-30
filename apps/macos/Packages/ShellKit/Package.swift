// swift-tools-version: 6.0
//
// ShellKit holds every piece of the macOS shell that can be tested without
// launching the app: identity/config generation, the stdio NDJSON protocol,
// the Keychain wrapper and secret broker, the server supervisor, the web view
// navigation/bridge policies and the session handshake.
//
// The platform floor below must not be higher than `minimumMacOS` in
// project.config.json; ConfigGenerator enforces that relationship.
import PackageDescription

let package = Package(
    name: "ShellKit",
    platforms: [.macOS(.v14)],
    products: [
        .library(name: "ShellKit", targets: ["ShellKit"]),
        .executable(name: "shellkit-config", targets: ["shellkit-config"]),
    ],
    targets: [
        .target(
            name: "ShellKit",
            linkerSettings: [
                .linkedFramework("Security"),
                .linkedFramework("CoreServices"),
                .linkedFramework("LocalAuthentication"),
            ]
        ),
        .executableTarget(name: "shellkit-config", dependencies: ["ShellKit"]),
        .testTarget(name: "ShellKitTests", dependencies: ["ShellKit"]),
    ],
    swiftLanguageModes: [.v6]
)
