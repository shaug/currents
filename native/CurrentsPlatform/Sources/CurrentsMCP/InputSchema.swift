import Foundation

/// Whether `value`, as `JSONSerialization` reads it, matches the JSON
/// schema `schema`. It checks the keywords the contract schema uses for a
/// tool's input: `type`, `const`, `enum`, `properties`, `required`,
/// `additionalProperties`, `items`, `maxItems`, `maxLength`, `pattern`,
/// `minimum`, `maximum`, `oneOf`, `anyOf` and `not`. The owner checks the
/// rest, such as each string's `format`.
func matches(_ value: Any, _ schema: [String: Any]) -> Bool {
    if let type = schema["type"] {
        let types = type as? [String] ?? [type as? String ?? ""]
        guard types.contains(where: { has(value, type: $0) }) else { return false }
    }
    if let constant = schema["const"], !same(value, constant) { return false }
    if let options = schema["enum"] as? [Any], !options.contains(where: { same(value, $0) }) { return false }
    if let object = value as? [String: Any] {
        let properties = schema["properties"] as? [String: [String: Any]] ?? [:]
        let required = schema["required"] as? [String] ?? []
        guard required.allSatisfy({ object[$0] != nil }) else { return false }
        for (key, field) in object {
            if let property = properties[key] {
                guard matches(field, property) else { return false }
            } else if schema["additionalProperties"] as? Bool == false {
                return false
            }
        }
    }
    if let array = value as? [Any] {
        if let most = schema["maxItems"] as? Int, array.count > most { return false }
        if let items = schema["items"] as? [String: Any], !array.allSatisfy({ matches($0, items) }) { return false }
    }
    if let string = value as? String {
        if let most = schema["maxLength"] as? Int, string.unicodeScalars.count > most { return false }
        if let pattern = schema["pattern"] as? String, string.range(of: pattern, options: .regularExpression) == nil {
            return false
        }
    }
    if let number = value as? NSNumber, !isBool(number) {
        if let least = schema["minimum"] as? NSNumber, number.compare(least) == .orderedAscending { return false }
        if let most = schema["maximum"] as? NSNumber, number.compare(most) == .orderedDescending { return false }
    }
    if let options = schema["oneOf"] as? [[String: Any]], options.filter({ matches(value, $0) }).count != 1 {
        return false
    }
    if let options = schema["anyOf"] as? [[String: Any]], !options.contains(where: { matches(value, $0) }) {
        return false
    }
    if let excluded = schema["not"] as? [String: Any], matches(value, excluded) { return false }
    return true
}

/// Whether `value` is a JSON value of schema type `type`.
private func has(_ value: Any, type: String) -> Bool {
    switch type {
    case "object": return value is [String: Any]
    case "array": return value is [Any]
    case "string": return value is String
    case "null": return value is NSNull
    case "boolean": return (value as? NSNumber).map(isBool) ?? false
    case "number": return (value as? NSNumber).map { !isBool($0) } ?? false
    case "integer":
        guard let number = value as? NSNumber, !isBool(number) else { return false }
        return number.doubleValue.rounded() == number.doubleValue
    default: return false
    }
}

/// Whether `value` and `other` are the same JSON value. A boolean equals
/// only a boolean, though `NSNumber` treats `true` as 1.
private func same(_ value: Any, _ other: Any) -> Bool {
    let flags = [value, other].compactMap { ($0 as? NSNumber).map(isBool) }
    guard flags.allSatisfy({ $0 }) || !flags.contains(true) else { return false }
    return (value as? NSObject)?.isEqual(other) ?? false
}

private func isBool(_ number: NSNumber) -> Bool {
    CFGetTypeID(number) == CFBooleanGetTypeID()
}
