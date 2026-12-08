// swift-tools-version: 5.10
//
// SwiftPM package for the Morrow host binding.
//
// The `CMorrow` system library target imports the canonical C header from
// c/include/morrow.h and links `libmorrow_ffi`. By default it looks for the
// library in the repository's `target/debug` directory (build it with
// `cargo build -p morrow-ffi`). Set MORROW_LIB_DIR to use another directory,
// for example `target/release`.

import PackageDescription

let libDir = Context.environment["MORROW_LIB_DIR"] ?? "\(Context.packageDirectory)/../target/debug"

let package = Package(
    name: "Morrow",
    platforms: [
        .macOS(.v10_15),
    ],
    products: [
        .library(name: "Morrow", targets: ["Morrow"]),
    ],
    targets: [
        .systemLibrary(name: "CMorrow", path: "Sources/CMorrow"),
        .target(
            name: "Morrow",
            dependencies: ["CMorrow"],
            linkerSettings: [
                .unsafeFlags(["-L\(libDir)", "-Xlinker", "-rpath", "-Xlinker", libDir]),
            ]
        ),
        .testTarget(name: "MorrowTests", dependencies: ["Morrow"]),
    ]
)
