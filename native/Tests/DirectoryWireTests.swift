#if os(macOS)
import CurrentsTransport
import Foundation
import Testing

// CUR-037: the directory's Swift wire types over inline JSON. These tests
// open no dataset.

/// The JSON object `data` holds.
private func object(_ data: Data) throws -> NSDictionary {
    try #require(JSONSerialization.jsonObject(with: data) as? NSDictionary)
}

/// A `Directory` answer's value holding `entries`.
private func page(_ entries: String) -> Data {
    Data("""
    {"dataset_id": "00000000-0000-0000-0000-000003400004", "entries": [\(entries)],
     "health": ["healthy"], "next_cursor": "7b7d", "processed_head": "3",
     "query_semantics_version": 1, "selection_policy_version": 1, "through_commit": "2",
     "unit_catalog_version": 4}
    """.utf8)
}

@Test func cur_037_directory_wire() throws {
    // The `Directory` vector in fixtures/contracts/v1/requests.json, with
    // each cursor.
    let vector = #"{"kind": "Directory", "value": {"page_cursor": null}}"#
    #expect(try object(DirectoryRequest.encoded(pageCursor: nil)) == object(Data(vector.utf8)))
    let later = #"{"kind": "Directory", "value": {"page_cursor": "ab"}}"#
    #expect(try object(DirectoryRequest.encoded(pageCursor: "ab")) == object(Data(later.utf8)))

    let entries = """
    {"kind": "Unit", "value": {"unit_id": "00000000-0000-0000-0000-000000000001",
     "native_code": "USD", "exponent": 2, "kind": "Currency"}},
    {"kind": "Component", "value": {"component_id": "00000000-0000-0000-0000-000000000011",
     "account_id": "00000000-0000-0000-0000-000000000010", "display_name": "Synthetic checking",
     "account_class": "Asset", "unit_id": "00000000-0000-0000-0000-000000000001",
     "lifecycle": "Open"}},
    {"kind": "Organization", "value": {"id": "00000000-0000-0000-0000-000000000611",
     "field": "Category", "text": "Cafes", "parent": "00000000-0000-0000-0000-000000000610"}}
    """
    let decoded = try JSONDecoder().decode(DirectoryPage.self, from: page(entries))
    let usd = try #require(UUID(uuidString: "00000000-0000-0000-0000-000000000001"))
    #expect(decoded.datasetID == UUID(uuidString: "00000000-0000-0000-0000-000003400004"))
    #expect(decoded.processedHead == 3 && decoded.throughCommit == 2)
    #expect(decoded.querySemanticsVersion == 1 && decoded.selectionPolicyVersion == 1)
    #expect(decoded.unitCatalogVersion == 4)
    #expect(decoded.health == ["healthy"] && decoded.nextCursor == "7b7d")
    guard decoded.entries.count == 3,
          case .unit(let unit) = decoded.entries[0],
          case .component(let component) = decoded.entries[1],
          case .organization(let organization) = decoded.entries[2]
    else {
        Issue.record("entries \(decoded.entries)")
        return
    }
    #expect(unit.unitID == usd && unit.nativeCode == "USD" && unit.exponent == 2 && unit.kind == "Currency")
    #expect(component.componentID == UUID(uuidString: "00000000-0000-0000-0000-000000000011"))
    #expect(component.accountID == UUID(uuidString: "00000000-0000-0000-0000-000000000010"))
    #expect(component.displayName == "Synthetic checking" && component.accountClass == "Asset")
    #expect(component.unitID == usd && component.lifecycle == "Open")
    #expect(organization.id == UUID(uuidString: "00000000-0000-0000-0000-000000000611"))
    #expect(organization.field == "Category" && organization.text == "Cafes")
    #expect(organization.parent == UUID(uuidString: "00000000-0000-0000-0000-000000000610"))

    // The `Directory` answer vector in fixtures/contracts/v1/responses.json.
    let empty = try JSONDecoder().decode(DirectoryPage.self, from: Data("""
    {"dataset_id": "00000000-0000-0000-0000-000000000001", "entries": [], "health": [],
     "next_cursor": null, "processed_head": "1", "query_semantics_version": 1,
     "selection_policy_version": 1, "through_commit": "1", "unit_catalog_version": 1}
    """.utf8))
    #expect(empty.datasetID == UUID(uuidString: "00000000-0000-0000-0000-000000000001"))
    #expect(empty.processedHead == 1 && empty.throughCommit == 1 && empty.unitCatalogVersion == 1)
    #expect(empty.entries.isEmpty && empty.health.isEmpty && empty.nextCursor == nil)

    let unknown = #"{"kind": "Position", "value": {}}"#
    #expect(throws: DecodingError.self) {
        try JSONDecoder().decode(DirectoryPage.self, from: page(unknown))
    }
}
#endif
