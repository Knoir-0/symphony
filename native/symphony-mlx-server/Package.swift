// swift-tools-version: 6.2

import PackageDescription

let package = Package(
    name: "SymphonyMlxServer",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .executable(
            name: "symphony-mlx-server",
            targets: ["SymphonyMlxServer"]
        ),
    ],
    dependencies: [
        .package(
            url: "https://github.com/ml-explore/mlx-swift-lm",
            from: "3.33.0",
            traits: []
        ),
        .package(
            url: "https://github.com/ml-explore/mlx-swift",
            from: "0.33.0"
        ),
        .package(
            url: "https://github.com/huggingface/swift-transformers",
            from: "1.3.0"
        ),
    ],
    targets: [
        .executableTarget(
            name: "SymphonyMlxServer",
            dependencies: [
                .product(name: "MLX", package: "mlx-swift"),
                .product(name: "MLXLLM", package: "mlx-swift-lm"),
                .product(name: "MLXVLM", package: "mlx-swift-lm"),
                .product(name: "MLXLMCommon", package: "mlx-swift-lm"),
                .product(name: "Tokenizers", package: "swift-transformers"),
            ],
            path: "Sources/SymphonyMlxServer"
        ),
    ]
)
