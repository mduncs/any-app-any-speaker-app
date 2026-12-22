// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "AnyAppAnySpeaker",
    platforms: [.macOS(.v14)],
    products: [.executable(name: "AnyAppAnySpeaker", targets: ["Menubar"])],
    targets: [
        .target(name: "AudioRouteClient", resources: [.copy("RealData")]),
        .executableTarget(name: "Menubar", dependencies: ["AudioRouteClient"]),
        .executableTarget(name: "ClientChecks", dependencies: ["AudioRouteClient"],
                    path: "Tests/AudioRouteClientTests",
                    resources: [.copy("fake_server.py")])
    ]
)
