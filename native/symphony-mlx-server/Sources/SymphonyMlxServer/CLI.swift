import Darwin
import Foundation

private func parseArgs() -> ServerConfig {
    let args = CommandLine.arguments
    var modelDirPath: String? = nil
    var modelId: String? = nil
    var host = "127.0.0.1"
    var port: UInt16 = 8080
    var contextLength = 32768
    var kvBits: Int? = 8
    var kvGroupSize = 64
    var gpuCacheLimitMB: Int? = nil

    var i = 1
    while i < args.count {
        let flag = args[i]
        func nextVal() -> String {
            guard i + 1 < args.count else {
                fputs("missing value for \(flag)\n", stderr)
                exit(2)
            }
            i += 1
            return args[i]
        }

        switch flag {
        case "--model-dir", "--model":
            modelDirPath = nextVal()
        case "--model-id":
            modelId = nextVal()
        case "--host":
            host = nextVal()
        case "--port":
            port = UInt16(nextVal()) ?? 8080
        case "--ctx-size":
            contextLength = Int(nextVal()) ?? 32768
        case "--kv-bits":
            let v = nextVal()
            kvBits = (v == "none" || v == "0") ? nil : Int(v)
        case "--kv-group-size":
            kvGroupSize = Int(nextVal()) ?? 64
        case "--gpu-cache-mb":
            gpuCacheLimitMB = Int(nextVal())
        case "--help", "-h":
            fputs(
                """
                Usage: symphony-mlx-server --model-dir <path> [options]
                  --model-dir <path>      Local MLX model directory (required)
                  --model-id <id>         Model identifier reported in /props (default: dir name)
                  --host <addr>           Bind address (default: 127.0.0.1)
                  --port <port>           TCP port (default: 8080)
                  --ctx-size <tokens>     Advertised context length (default: 32768)
                  --kv-bits <4|8|none>    KV cache quantization bits (default: 8)
                  --kv-group-size <n>     KV cache group size (default: 64)
                  --gpu-cache-mb <mb>     MLX GPU cache limit in MiB
                """,
                stderr
            )
            exit(0)
        default:
            fputs("unknown argument: \(flag)\n", stderr)
            exit(2)
        }
        i += 1
    }

    guard let path = modelDirPath, !path.isEmpty else {
        fputs("error: --model-dir is required\n", stderr)
        exit(2)
    }

    let url = URL(fileURLWithPath: path, isDirectory: true)
    return ServerConfig(
        modelDir: url,
        modelId: modelId ?? url.lastPathComponent,
        host: host,
        port: port,
        contextLength: contextLength,
        kvBits: kvBits,
        kvGroupSize: kvGroupSize,
        gpuCacheLimitMB: gpuCacheLimitMB
    )
}

@main
struct SymphonyMlxServerCLI {
    static func main() async {
        // Immediate clean exit on SIGTERM/SIGINT so Symphony preemption stays <500ms.
        signal(SIGTERM) { _ in _exit(0) }
        signal(SIGINT) { _ in _exit(0) }

        let config = parseArgs()
        do {
            let engine = try await MlxEngine.load(config: config)
            let server = LoopbackHttpServer(host: config.host, port: config.port, engine: engine)
            try server.start()

            // Keep the process alive until signaled.
            try await Task.sleep(nanoseconds: UInt64.max)
        } catch {
            fputs("[symphony-mlx-server] fatal: \(error.localizedDescription)\n", stderr)
            exit(1)
        }
    }
}
