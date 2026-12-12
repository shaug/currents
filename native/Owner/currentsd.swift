import CurrentsEngine
import CurrentsOwner
import CurrentsTransport
import Foundation

/// The owner process. launchd starts it when a client looks up
/// `com.currents.owner`, and it holds the user's dataset until `SIGTERM`.
@main enum Currentsd {
    static func main() async {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let trust = CodeSigningPeerTrust(info: Bundle.main.infoDictionary ?? [:])
        let host = OwnerHost(vault: KeychainKeyVault(), engine: EngineActor(), trust: trust)
        do {
            try await host.start(applicationSupport: support)
        } catch OwnerError.alreadyRunning {
            exit(EX_TEMPFAIL)
        } catch {
            FileHandle.standardError.write(Data("currentsd: \(error)\n".utf8))
            exit(EX_OSERR)
        }
        await host.coordinator.start()
        await host.service.listen(on: NSXPCListener(machServiceName: ownerServiceName))

        signal(SIGTERM, SIG_IGN)
        let (terminations, terminated) = AsyncStream.makeStream(of: Void.self)
        let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        source.setEventHandler { terminated.yield() }
        source.resume()
        for await _ in terminations { break }
        source.cancel()
        await host.shutdown()
        exit(0)
    }
}
