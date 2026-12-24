// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "RCSApple",
    platforms: [
        .macOS(.v14),
        .iOS(.v17),
    ],
    products: [
        .library(
            name: "RcsFFI",
            targets: ["RcsFFI"]
        ),
        .library(
            name: "RcsAppleCore",
            targets: ["RcsAppleCore"]
        ),
        .executable(
            name: "RcsApp",
            targets: ["RcsApp"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "RcsFFIBinary",
            path: "Frameworks/RcsFFI.xcframework"
        ),
        .target(
            name: "RcsFFI",
            dependencies: ["RcsFFIBinary"],
            path: "Sources/RcsFFI",
            linkerSettings: [
                .linkedFramework("Security"),
                .linkedFramework("CoreFoundation"),
            ]
        ),
        .target(
            name: "RcsAppleCore",
            dependencies: ["RcsFFI"],
            path: "Sources/RcsAppleCore",
            linkerSettings: [
                .linkedFramework("AVFoundation"),
                .linkedFramework("CoreMedia"),
                .linkedFramework("CoreVideo"),
                .linkedFramework("GameController"),
                .linkedFramework("Metal"),
                .linkedFramework("MetalKit"),
                .linkedFramework("VideoToolbox"),
                .linkedFramework("AppKit", .when(platforms: [.macOS])),
                .linkedFramework("ApplicationServices", .when(platforms: [.macOS])),
                .linkedFramework("ScreenCaptureKit", .when(platforms: [.macOS])),
                .linkedFramework("UIKit", .when(platforms: [.iOS])),
            ]
        ),
        .executableTarget(
            name: "RcsApp",
            dependencies: ["RcsAppleCore"],
            path: "Sources/RcsApp"
        ),
        .testTarget(
            name: "RcsAppleCoreTests",
            dependencies: ["RcsAppleCore"],
            path: "Tests/RcsAppleCoreTests"
        ),
    ]
)
