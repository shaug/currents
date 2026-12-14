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
        let sign = amount.coefficient.hasPrefix("-") ? "-" : ""
        var digits = String(amount.coefficient.dropFirst(sign.count)) + String(repeating: "0", count: places - amount.scale)
        if digits.count <= places {
            digits = String(repeating: "0", count: places + 1 - digits.count) + digits
        }
        let whole = String(digits.dropLast(places))
        let number = places == 0 ? whole : whole + "." + String(digits.suffix(places))
        return sign + number + " " + unit.nativeCode
    }
}
