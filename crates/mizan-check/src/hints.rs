//! What a name of another language is called here: notes for "unknown name" messages.

/// `int`, `string`, `Vec`, ... where a type is expected.
pub(crate) fn ty(name: &str) -> Option<String> {
    let here = match name {
        "int" | "integer" | "Integer" | "i64" | "long" => "Int",
        "i32" => "Int32",
        "u8" | "byte" => "UInt8",
        "str" | "string" | "Str" => "String",
        "bool" | "boolean" | "Boolean" => "Bool",
        "float" | "double" | "Float" | "Double" | "f64" => "Float64",
        "Array" | "Vec" | "list" | "vector" => "List[T]",
        "Dict" | "HashMap" | "dict" | "map" => "Map[K, V]",
        "Optional" | "Maybe" => "Option[T]",
        "void" | "None" | "Void" => "Unit",
        _ => return None,
    };
    Some(format!("the type is called `{here}`"))
}

/// `True`, `null`, ... where a value is expected.
pub(crate) fn value(name: &str) -> Option<String> {
    match name {
        "True" => Some("write `true`".into()),
        "False" => Some("write `false`".into()),
        "null" | "nil" | "undefined" | "NULL" => Some("there is no null: a value that may be missing is an `Option[T]`, `Some(x)` or `None`".into()),
        "this" => Some("write `self`".into()),
        _ => None,
    }
}

/// `println(...)`, `panic(...)`, ...
pub(crate) fn function(name: &str) -> Option<String> {
    match name {
        "print" | "println" | "printf" | "puts" | "echo" => Some("print with `sys.out.print_line(text)`, where `sys` is the parameter of `fn main(sys: System)`".into()),
        "len" | "length" => Some("write `x.len()`".into()),
        "str" | "string" | "String" => Some("write `\"${x}\"`".into()),
        "int" | "Int" => Some("write `Int.parse(text)` or `x.to_int()`".into()),
        _ => None,
    }
}

/// The method `name` of other languages on a value of type `on` (`List`, `String`, ...).
pub(crate) fn method(name: &str, on: &str) -> Option<String> {
    let sized = matches!(on, "List" | "String" | "Map" | "Set" | "Bytes");
    let here = match name {
        "length" | "size" | "count" if sized => "len()",
        "add" | "push_back" if on == "List" => "push(x)",
        "add" if on == "Set" => "insert(x)",
        "includes" | "has" if matches!(on, "List" | "String" | "Set") => "contains(x)",
        "has" | "contains" if on == "Map" => "contains_key(k)",
        "upper" | "toUpperCase" | "to_uppercase" if on == "String" => "to_upper()",
        "lower" | "toLowerCase" | "to_lowercase" if on == "String" => "to_lower()",
        "strip" if on == "String" => "trim()",
        "to_int" | "parse" | "parse_int" if on == "String" => return Some("write `Int.parse(text)`, which gives a `Result`".into()),
        "to_float" if on == "String" => return Some("write `Float64.parse(text)`, which gives a `Result`".into()),
        "append" | "push" if on == "String" => return Some("write `s += text` on a `var`".into()),
        "unwrap_or" if matches!(on, "Option" | "Result") => return Some("use `.or(x)`: the value, or `x` when there is none".into()),
        "unwrap" | "expect" if matches!(on, "Option" | "Result") => return Some("take the value with `match`, `?` (which returns the missing case), or `.or(x)`".into()),
        _ => return None,
    };
    Some(format!("write `.{here}`"))
}
