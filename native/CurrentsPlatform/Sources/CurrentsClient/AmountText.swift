import CurrentsTransport

/// Writes an amount as the engine wrote it, digit for digit. It moves
/// characters only: no floating point, `Decimal` or arithmetic touches the
/// value.
public enum AmountText {
    /// The coefficient's digits with the decimal point `scale` places from
    /// the right, zeros added up to the unit's exponent, every digit past
    /// it kept, the sign in front and the unit's code after.
    public static func render(_ amount: Amount, unit: DirectoryUnit) -> String {
        let places = max(amount.scale, unit.exponent)
        var digits = amount.coefficient.drop { $0 == "-" } + String(repeating: "0", count: places - amount.scale)
        if digits.count <= places {
            digits = String(repeating: "0", count: places + 1 - digits.count) + digits
        }
        let point = digits.index(digits.endIndex, offsetBy: -places)
        let number = places == 0 ? digits : digits[..<point] + "." + digits[point...]
        return (amount.coefficient.hasPrefix("-") ? "-" : "") + number + " " + unit.nativeCode
    }
}
