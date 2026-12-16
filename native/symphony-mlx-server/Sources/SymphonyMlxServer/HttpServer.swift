import Foundation
import Network

/// Minimal, zero-dependency HTTP/1.1 + SSE loopback server using `Network.framework`.
final class LoopbackHttpServer: @unchecked Sendable {
    private let host: String
    private let port: UInt16
    private let engine: MlxEngine
    private let queue = DispatchQueue(label: "dev.knoir.symphony.mlx.http", qos: .userInitiated)
    private var listener: NWListener?

    init(host: String, port: UInt16, engine: MlxEngine) {
        self.host = host
        self.port = port
        self.engine = engine
    }

    func start() throws {
        let params = NWParameters.tcp
        params.allowLocalEndpointReuse = true
        guard let nwPort = NWEndpoint.Port(rawValue: port) else {
            throw NSError(domain: "SymphonyMlxServer", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "Invalid TCP port: \(port)"
            ])
        }
        let listener = try NWListener(using: params, on: nwPort)
        listener.stateUpdateHandler = { [host, port] state in
            switch state {
            case .ready:
                fputs("[symphony-mlx-server] listening on http://\(host):\(port)\n", stderr)
            case .failed(let err):
                fputs("[symphony-mlx-server] listener failed: \(err)\n", stderr)
                exit(1)
            default:
                break
            }
        }
        listener.newConnectionHandler = { [weak self] conn in
            self?.handleConnection(conn)
        }
        listener.start(queue: queue)
        self.listener = listener
    }

    func stop() {
        listener?.cancel()
        listener = nil
    }

    private final class ActiveTaskBox: @unchecked Sendable {
        private let lock = NSLock()
        private var task: Task<Void, Never>?

        func set(_ newTask: Task<Void, Never>) {
            lock.lock()
            task = newTask
            lock.unlock()
        }

        func cancel() {
            lock.lock()
            let current = task
            task = nil
            lock.unlock()
            current?.cancel()
        }
    }

    private func handleConnection(_ conn: NWConnection) {
        let activeTaskBox = ActiveTaskBox()

        conn.stateUpdateHandler = { state in
            if case .cancelled = state {
                activeTaskBox.cancel()
            } else if case .failed = state {
                activeTaskBox.cancel()
            }
        }
        conn.start(queue: queue)

        readHttpRequest(conn: conn, buffer: Data()) { [weak self] result in
            guard let self else {
                conn.cancel()
                return
            }
            switch result {
            case .failure:
                conn.cancel()
            case .success(let req):
                let task = Task {
                    await self.dispatch(request: req, conn: conn)
                }
                activeTaskBox.set(task)
            }
        }
    }

    private struct HttpRequest: Sendable {
        let method: String
        let path: String
        let headers: [String: String]
        let body: Data
    }

    private func readHttpRequest(
        conn: NWConnection,
        buffer: Data,
        completion: @escaping @Sendable (Result<HttpRequest, Error>) -> Void
    ) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, isComplete, error in
            guard let self else { return }
            if let error {
                completion(.failure(error))
                return
            }
            var nextBuf = buffer
            if let data {
                nextBuf.append(data)
            }

            if let headerEnd = nextBuf.range(of: Data("\r\n\r\n".utf8)) {
                let headerData = nextBuf[..<headerEnd.lowerBound]
                guard let headerStr = String(data: headerData, encoding: .utf8) else {
                    completion(.failure(NSError(domain: "HTTP", code: 400)))
                    return
                }
                let lines = headerStr.components(separatedBy: "\r\n")
                guard let firstLine = lines.first else {
                    completion(.failure(NSError(domain: "HTTP", code: 400)))
                    return
                }
                let parts = firstLine.split(separator: " ")
                guard parts.count >= 2 else {
                    completion(.failure(NSError(domain: "HTTP", code: 400)))
                    return
                }
                let method = String(parts[0])
                let rawPath = String(parts[1])
                let path = rawPath.split(separator: "?").first.map(String.init) ?? rawPath

                var headers: [String: String] = [:]
                for line in lines.dropFirst() {
                    if let colon = line.firstIndex(of: ":") {
                        let k = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
                        let v = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                        headers[k] = v
                    }
                }

                let contentLength = Int(headers["content-length"] ?? "0") ?? 0
                let bodyStart = headerEnd.upperBound
                let availableBody = nextBuf.count - bodyStart

                if availableBody >= contentLength {
                    let body = nextBuf.subdata(in: bodyStart ..< (bodyStart + contentLength))
                    completion(.success(HttpRequest(method: method, path: path, headers: headers, body: body)))
                    return
                }
            }

            if isComplete {
                completion(.failure(NSError(domain: "HTTP", code: 499)))
                return
            }
            self.readHttpRequest(conn: conn, buffer: nextBuf, completion: completion)
        }
    }

    private func dispatch(request: HttpRequest, conn: NWConnection) async {
        switch (request.method, request.path) {
        case ("GET", "/health"):
            sendJSON(conn: conn, status: "200 OK", body: Data("{\"status\":\"ok\"}".utf8))

        case ("GET", "/props"):
            let props = await engine.getPropsData()
            sendJSON(conn: conn, status: "200 OK", body: props)

        case ("POST", "/v1/chat/completions"):
            await handleChatCompletions(body: request.body, conn: conn)

        default:
            sendJSON(
                conn: conn,
                status: "404 Not Found",
                body: Data("{\"error\":\"not found\"}".utf8)
            )
        }
    }

    private func handleChatCompletions(body: Data, conn: NWConnection) async {
        let parsed: ChatCompletionRequest
        do {
            parsed = try parseChatCompletionRequest(from: body)
        } catch {
            let errObj = ["error": ["message": error.localizedDescription]]
            let errData = (try? JSONSerialization.data(withJSONObject: errObj)) ?? Data()
            sendJSON(conn: conn, status: "400 Bad Request", body: errData)
            return
        }

        let completionId = "chatcmpl-\(UUID().uuidString.prefix(12))"
        let created = Int(Date().timeIntervalSince1970)

        if parsed.stream {
            let headers =
                "HTTP/1.1 200 OK\r\n" +
                "Content-Type: text/event-stream; charset=utf-8\r\n" +
                "Cache-Control: no-cache\r\n" +
                "Connection: close\r\n\r\n"
            sendChunk(conn: conn, data: Data(headers.utf8))

            do {
                _ = try await engine.runChatCompletion(
                    request: parsed,
                    completionId: completionId,
                    created: created,
                    onSSE: { frame in
                        conn.send(content: frame, completion: .idempotent)
                    }
                )
            } catch {
                let errChunk = encodeSSEChunk(["error": ["message": error.localizedDescription]])
                conn.send(content: errChunk, completion: .idempotent)
            }

            conn.send(content: nil, isComplete: true, completion: .contentProcessed { _ in
                conn.cancel()
            })
        } else {
            do {
                let summary = try await engine.runChatCompletion(
                    request: parsed,
                    completionId: completionId,
                    created: created,
                    onSSE: nil
                )
                var message: [String: Any] = [
                    "role": "assistant",
                    "content": summary.content,
                ]
                if !summary.reasoning.isEmpty {
                    message["reasoning_content"] = summary.reasoning
                }
                if !summary.toolCalls.isEmpty {
                    message["tool_calls"] = summary.toolCalls
                }
                let totalPrompt = summary.promptTokens + summary.cachedTokens
                let responseObj: [String: Any] = [
                    "id": completionId,
                    "object": "chat.completion",
                    "created": created,
                    "model": parsed.model,
                    "choices": [
                        [
                            "index": 0,
                            "message": message,
                            "finish_reason": summary.finishReason,
                        ]
                    ],
                    "usage": [
                        "prompt_tokens": totalPrompt,
                        "completion_tokens": summary.completionTokens,
                        "total_tokens": totalPrompt + summary.completionTokens,
                        "prompt_tokens_details": [
                            "cached_tokens": summary.cachedTokens
                        ],
                    ],
                    "timings": [
                        "prompt_n": summary.promptTokens,
                        "cache_n": summary.cachedTokens,
                        "prompt_ms": summary.promptMs,
                        "predicted_n": summary.completionTokens,
                        "predicted_ms": summary.generateMs,
                        "predicted_per_second": summary.tokensPerSecond,
                    ],
                ]
                let data = (try? JSONSerialization.data(withJSONObject: responseObj)) ?? Data("{}".utf8)
                sendJSON(conn: conn, status: "200 OK", body: data)
            } catch {
                let errObj = ["error": ["message": error.localizedDescription]]
                let errData = (try? JSONSerialization.data(withJSONObject: errObj)) ?? Data()
                sendJSON(conn: conn, status: "500 Internal Server Error", body: errData)
            }
        }
    }

    private func sendChunk(conn: NWConnection, data: Data) {
        conn.send(content: data, completion: .idempotent)
    }

    private func sendJSON(conn: NWConnection, status: String, body: Data) {
        let header =
            "HTTP/1.1 \(status)\r\n" +
            "Content-Type: application/json; charset=utf-8\r\n" +
            "Content-Length: \(body.count)\r\n" +
            "Connection: close\r\n\r\n"
        var full = Data(header.utf8)
        full.append(body)
        conn.send(content: full, isComplete: true, completion: .contentProcessed { _ in
            conn.cancel()
        })
    }
}
