import Foundation
import LocalAuthentication
import Security

public enum KeyVaultError: Error, Equatable, Sendable {
    /// `SecRandomCopyBytes` answered this status, so no key was made.
    case random(OSStatus)
    /// The Keychain answered this status, such as `errSecUserCanceled`,
    /// `errSecAuthFailed` or `errSecItemNotFound`.
    case keychain(OSStatus)
    /// The Keychain item does not hold 32 bytes.
    case malformed
}

/// The 32 bytes of one key. The handle zeroes them when it ends, and lends
/// them only to the Keychain and to the engine's open.
// Unchecked Sendable: a noncopyable handle has one owner at a time, so
// sending it moves the bytes' ownership.
public struct DatasetKeyHandle: ~Copyable, @unchecked Sendable {
    private let bytes: UnsafeMutableRawBufferPointer

    /// Makes the bytes with `SecRandomCopyBytes`, and fails rather than use
    /// any other source.
    init() throws {
        let bytes = UnsafeMutableRawBufferPointer.allocate(byteCount: 32, alignment: 1)
        let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, bytes.baseAddress!)
        guard status == errSecSuccess else {
            Self.clear(bytes)
            throw KeyVaultError.random(status)
        }
        self.bytes = bytes
    }

    /// Copies a Keychain item's bytes.
    init(copying data: Data) throws {
        guard data.count == 32 else { throw KeyVaultError.malformed }
        bytes = .allocate(byteCount: 32, alignment: 1)
        bytes.copyBytes(from: data)
    }

    deinit { Self.clear(bytes) }

    private static func clear(_ bytes: UnsafeMutableRawBufferPointer) {
        _ = memset_s(bytes.baseAddress, bytes.count, 0, bytes.count)
        bytes.deallocate()
    }

    /// Opens the dataset `request` names on `engine` with these bytes. The
    /// `Data` that `engine` receives shares the handle's memory.
    func open(request: Data, on engine: some DatasetEngine) async throws {
        try await engine.open(request: request, key: shared)
    }

    /// The bytes, without a copy. Valid only while the handle lives.
    fileprivate var shared: Data {
        Data(bytesNoCopy: bytes.baseAddress!, count: bytes.count, deallocator: .none)
    }
}

/// How the Keychain protects an item.
public struct KeyProtection: Equatable, Sendable {
    /// A `kSecAttrAccessible` value.
    public let accessible: String
    public let flags: SecAccessControlCreateFlags

    /// Readable only on this device while it is unlocked, after the owner
    /// authenticates.
    public static let ownerOnly = KeyProtection(
        accessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly as String, flags: .userPresence
    )
}

/// The Keychain calls a `KeychainKeyVault` makes. Each throws
/// `KeyVaultError.keychain` with the status the Keychain answered.
public protocol KeychainAdapter: Sendable {
    /// Adds a generic password. `secret` is valid only during the call.
    func add(_ secret: Data, service: String, account: String, protection: KeyProtection) throws
    /// Reads a generic password after the owner authenticates for `reason`.
    func read(service: String, account: String, reason: String) throws -> Data
    func delete(service: String, account: String) throws
}

/// The owner host's keys, each stored under its key ID.
public protocol KeyVault: Sendable {
    func createDatasetKey(keyID: UUID) async throws -> DatasetKeyHandle
    /// Reads a dataset key after the owner authenticates for `reason`.
    func loadDatasetKey(keyID: UUID, reason: String) async throws -> DatasetKeyHandle
    /// Makes a recovery key and stores its device copy. Call it only after
    /// the owner consents to that copy.
    func storeRecoveryKeyWithConsent(keyID: UUID) async throws -> DatasetKeyHandle
    /// Deletes the dataset and recovery keys stored under `keyID`.
    func retireKey(keyID: UUID) async throws
}

/// A `KeyVault` over the data-protection Keychain. Each key is a generic
/// password whose account is its key ID in hex, with
/// `KeyProtection.ownerOnly`. Keychain calls block, so the vault runs them
/// on its own serial queue.
public actor KeychainKeyVault: KeyVault {
    static let services = (dataset: "org.currents.dataset-key", recovery: "org.currents.recovery-key")
    private let queue = DispatchSerialQueue(label: "org.currents.keys")
    private let keychain: any KeychainAdapter

    public nonisolated var unownedExecutor: UnownedSerialExecutor { queue.asUnownedSerialExecutor() }

    public init(keychain: any KeychainAdapter = SystemKeychain()) {
        self.keychain = keychain
    }

    public func createDatasetKey(keyID: UUID) throws -> DatasetKeyHandle {
        try make(service: Self.services.dataset, keyID: keyID)
    }

    public func loadDatasetKey(keyID: UUID, reason: String) throws -> DatasetKeyHandle {
        try DatasetKeyHandle(copying: keychain.read(service: Self.services.dataset, account: keyID.keyHex, reason: reason))
    }

    public func storeRecoveryKeyWithConsent(keyID: UUID) throws -> DatasetKeyHandle {
        try make(service: Self.services.recovery, keyID: keyID)
    }

    public func retireKey(keyID: UUID) throws {
        for service in [Self.services.dataset, Self.services.recovery] {
            do {
                try keychain.delete(service: service, account: keyID.keyHex)
            } catch KeyVaultError.keychain(errSecItemNotFound) {}
        }
    }

    private func make(service: String, keyID: UUID) throws -> DatasetKeyHandle {
        let key = try DatasetKeyHandle()
        try keychain.add(key.shared, service: service, account: keyID.keyHex, protection: .ownerOnly)
        return key
    }
}

/// The macOS data-protection Keychain.
public struct SystemKeychain: KeychainAdapter {
    public init() {}

    public func add(_ secret: Data, service: String, account: String, protection: KeyProtection) throws {
        guard let access = SecAccessControlCreateWithFlags(nil, protection.accessible as CFString, protection.flags, nil)
        else { throw KeyVaultError.keychain(errSecParam) }
        var item = query(service, account)
        item[kSecValueData] = secret
        item[kSecAttrAccessControl] = access
        try check(SecItemAdd(item as CFDictionary, nil))
    }

    public func read(service: String, account: String, reason: String) throws -> Data {
        let context = LAContext()
        context.localizedReason = reason
        var item = query(service, account)
        item[kSecReturnData] = true
        item[kSecMatchLimit] = kSecMatchLimitOne
        item[kSecUseAuthenticationContext] = context
        var result: CFTypeRef?
        try check(SecItemCopyMatching(item as CFDictionary, &result))
        guard let data = result as? Data else { throw KeyVaultError.malformed }
        return data
    }

    public func delete(service: String, account: String) throws {
        try check(SecItemDelete(query(service, account) as CFDictionary))
    }

    private func query(_ service: String, _ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecUseDataProtectionKeychain: true,
         kSecAttrService: service, kSecAttrAccount: account]
    }

    private func check(_ status: OSStatus) throws {
        guard status == errSecSuccess else { throw KeyVaultError.keychain(status) }
    }
}

extension UUID {
    /// The 16 bytes in lowercase hex: the Keychain account and the open
    /// request's `key_id`.
    var keyHex: String { withUnsafeBytes(of: uuid) { $0.map { String(format: "%02x", $0) }.joined() } }
}
