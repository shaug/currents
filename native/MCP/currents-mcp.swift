import CurrentsMCP
import CurrentsTransport
import Foundation
import MachO

/// The MCP bridge. An agent starts it and speaks JSON-RPC 2.0 to it on
/// standard input and output, one message per line, until standard input
/// closes. It reaches the owner as the `mcp` client and writes only JSON-RPC
/// messages to standard output.
@main enum Bridge {
    static func main() async {
        let server = MCPServer(
            channel: XPCClient(client: .mcp, trust: CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])),
            tools: tools()
        )
        var line = Data()
        do {
            for try await byte in FileHandle.standardInput.bytes {
                guard byte == UInt8(ascii: "\n") else {
                    line.append(byte)
                    continue
                }
                await answer(line, server)
                line.removeAll()
            }
        } catch {}
        await answer(line, server)
    }

    /// Writes the reply to `line`, if it holds a message and the message
    /// takes one.
    static func answer(_ line: Data, _ server: MCPServer) async {
        guard !line.allSatisfy({ [0x20, 0x09, 0x0D].contains($0) }),
              let reply = await server.handle(line) else { return }
        FileHandle.standardOutput.write(reply + Data("\n".utf8))
    }

    /// The tools in `fixtures/contracts/v1/mcp-tools.json`, which the build
    /// embeds in this executable's `__TEXT,__mcp_tools` section.
    static func tools() -> Data {
        var size: UInt = 0
        let header = #dsohandle.assumingMemoryBound(to: mach_header_64.self)
        guard let bytes = getsectiondata(header, "__TEXT", "__mcp_tools", &size) else { return Data() }
        return Data(bytes: bytes, count: Int(size))
    }
}
