// swift-tools-version: 6.0
import PackageDescription

// `cargo build -p currents-ffi --target aarch64-apple-darwin` writes the
// unoptimized Rust staticlib here. Debug and Release both link it.
let rustLibrary = Context.packageDirectory + "/../../target/aarch64-apple-darwin/debug"

let package = Package(
    name: "CurrentsPlatform",
    platforms: [.macOS(.v15), .iOS(.v18)],
    products: [
        .library(name: "CurrentsPlatform", targets: ["CurrentsPlatform"]),
        // macOS only: no iOS build of the Rust library exists.
        .library(name: "CurrentsEngine", targets: ["CurrentsEngine"]),
        .library(name: "CurrentsOwner", targets: ["CurrentsOwner"]),
        // macOS only: the owner's XPC protocol, peer checks and directory
        // wire types, without Rust.
        .library(name: "CurrentsTransport", targets: ["CurrentsTransport"]),
        // macOS only: the authorization helper's approval steps, without Rust.
        .library(name: "CurrentsApproval", targets: ["CurrentsApproval"]),
        // macOS only: the app's owner status and read layer, without Rust.
        .library(name: "CurrentsClient", targets: ["CurrentsClient"]),
        // macOS only: the `currents` command, without Rust.
        .library(name: "CurrentsCLI", targets: ["CurrentsCLI"]),
        // macOS only: the MCP bridge's server, without Rust.
        .library(name: "CurrentsMCP", targets: ["CurrentsMCP"]),
        .executable(name: "currents-platform-probe", targets: ["CurrentsPlatformProbe"])
    ],
    targets: [
        // This private C probe is not the production C14 ABI.
        .target(name: "PlatformProbe", publicHeadersPath: "include"),
        .target(name: "CurrentsPlatform", dependencies: ["PlatformProbe"]),
        // The C14 ABI: include/module.modulemap names the repository's
        // include/currents.h.
        .target(name: "CurrentsFFI"),
        .target(
            name: "CurrentsEngine",
            dependencies: ["CurrentsFFI"],
            // Xcode builds package targets without the project's
            // ENABLE_TESTABILITY, so Release tests need this to reach the
            // internal test hooks through `@testable import`.
            swiftSettings: [.unsafeFlags(["-enable-testing"])],
            linkerSettings: [
                .unsafeFlags(["-L\(rustLibrary)"]),
                .linkedLibrary("currents_ffi"),
                // `cargo rustc -p currents-ffi --crate-type staticlib -- --print
                // native-static-libs` lists these.
                .linkedFramework("Security"),
                .linkedFramework("CoreFoundation"),
                .linkedLibrary("iconv"),
                .linkedLibrary("System"),
                .linkedLibrary("c"),
                .linkedLibrary("m")
            ]
        ),
        .target(name: "CurrentsTransport"),
        .target(
            name: "CurrentsApproval",
            dependencies: ["CurrentsTransport"],
            linkerSettings: [.linkedFramework("LocalAuthentication")]
        ),
        .target(name: "CurrentsClient", dependencies: ["CurrentsTransport"]),
        .target(name: "CurrentsCLI", dependencies: ["CurrentsClient", "CurrentsTransport"]),
        .target(name: "CurrentsMCP", dependencies: ["CurrentsTransport"]),
        .target(
            name: "CurrentsOwner",
            dependencies: ["CurrentsEngine", "CurrentsTransport"],
            // Release tests reach `OwnerHost`'s test hook through
            // `@testable import`, as with CurrentsEngine.
            swiftSettings: [.unsafeFlags(["-enable-testing"])]
        ),
        .executableTarget(name: "CurrentsPlatformProbe", dependencies: ["CurrentsPlatform"]),
        .testTarget(name: "CurrentsPlatformTests", dependencies: ["CurrentsPlatform"])
    ],
    swiftLanguageModes: [.v6]
)
