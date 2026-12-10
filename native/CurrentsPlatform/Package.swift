// swift-tools-version: 6.0
import PackageDescription

// `cargo build -p currents-ffi --target aarch64-apple-darwin` writes the Rust
// staticlib here, under `debug` or, with `--release`, under `release`.
let rustTarget = Context.packageDirectory + "/../../target/aarch64-apple-darwin"

let package = Package(
    name: "CurrentsPlatform",
    platforms: [.macOS(.v15), .iOS(.v18)],
    products: [
        .library(name: "CurrentsPlatform", targets: ["CurrentsPlatform"]),
        // macOS only: no iOS build of the Rust library exists.
        .library(name: "CurrentsEngine", targets: ["CurrentsEngine"]),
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
            linkerSettings: [
                .unsafeFlags(["-L\(rustTarget)/debug"], .when(configuration: .debug)),
                .unsafeFlags(["-L\(rustTarget)/release"], .when(configuration: .release)),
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
        .executableTarget(name: "CurrentsPlatformProbe", dependencies: ["CurrentsPlatform"]),
        .testTarget(name: "CurrentsPlatformTests", dependencies: ["CurrentsPlatform"])
    ],
    swiftLanguageModes: [.v6]
)
