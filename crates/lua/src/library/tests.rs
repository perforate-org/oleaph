//! Each library on a bare state, against what Redis's gives.

use mlua::{Lua, LuaString, Value};

/// A state with the libraries.
fn lua() -> Lua {
    let lua = Lua::new();
    super::install(&lua, &lua.globals()).unwrap();
    lua
}

/// What `chunk` returns, as bytes.
fn bytes(lua: &Lua, chunk: &str) -> Vec<u8> {
    lua.load(chunk)
        .eval::<LuaString>()
        .unwrap()
        .as_bytes()
        .to_vec()
}

/// Whether `chunk` fails.
fn fails(lua: &Lua, chunk: &str) -> bool {
    lua.load(chunk).exec().is_err()
}

#[test]
fn packed_values_unpack_as_they_were_in_each_size() {
    let lua = lua();
    lua.load(
        r#"
        function same(a, b)
            if type(a) ~= type(b) then return false end
            if type(a) ~= "table" then return a == b end
            for k, v in pairs(a) do if not same(v, b[k]) then return false end end
            for k in pairs(b) do if a[k] == nil then return false end end
            return true
        end
        function list(n) local t = {} for i = 1, n do t[i] = i % 7 end return t end
        function map(n) local t = {} for i = 1, n do t["k" .. i] = i end return t end
        "#,
    )
    .exec()
    .unwrap();
    let cases: [(&str, &[u8]); 34] = [
        ("0", &[0x00]),
        ("127", &[0x7f]),
        ("128", &[0xcc]),
        ("255", &[0xcc]),
        ("256", &[0xcd]),
        ("65535", &[0xcd]),
        ("65536", &[0xce]),
        ("2^32 - 1", &[0xce]),
        ("2^32", &[0xcf]),
        ("2^62", &[0xcf]),
        ("-1", &[0xff]),
        ("-32", &[0xe0]),
        ("-33", &[0xd0]),
        ("-128", &[0xd0]),
        ("-129", &[0xd1]),
        ("-32768", &[0xd1]),
        ("-32769", &[0xd2]),
        ("-2^31", &[0xd2]),
        ("-2^31 - 1", &[0xd3]),
        ("-2^62", &[0xd3]),
        ("1.5", &[0xca]),
        ("0.1", &[0xcb]),
        ("2^63", &[0xca]),
        ("true", &[0xc3]),
        ("false", &[0xc2]),
        ("string.rep('s', 31)", &[0xbf]),
        ("string.rep('s', 32)", &[0xd9, 32]),
        ("string.rep('s', 256)", &[0xda, 1, 0]),
        ("string.rep('s', 65536)", &[0xdb, 0, 1, 0, 0]),
        ("list(15)", &[0x9f]),
        ("list(16)", &[0xdc, 0, 16]),
        ("list(65536)", &[0xdd, 0, 1, 0, 0]),
        ("map(16)", &[0xde, 0, 16]),
        ("map(65536)", &[0xdf, 0, 1, 0, 0]),
    ];
    for (value, head) in cases {
        let packed = bytes(&lua, &format!("return cmsgpack.pack({value})"));
        assert!(packed.starts_with(head), "{value}: {packed:02x?}");
        let same: bool = lua
            .load(format!(
                "local v = {value} return same(v, cmsgpack.unpack(cmsgpack.pack(v)))"
            ))
            .eval()
            .unwrap();
        assert!(same, "{value} unpacks as it was");
    }
    assert_eq!(
        bytes(&lua, "return cmsgpack.pack({a = 1})"),
        [0x81, 0xa1, b'a', 1]
    );
    assert_eq!(
        bytes(&lua, "return cmsgpack.pack(nil, print)"),
        [0xc0, 0xc0]
    );
}

#[test]
fn tables_nested_past_sixteen_pack_as_nil() {
    let lua = lua();
    let nested = |depth: usize| {
        format!("local t = 1 for _ = 1, {depth} do t = {{t}} end return cmsgpack.pack(t)")
    };
    let sixteen = bytes(&lua, &nested(16));
    assert_eq!(sixteen.len(), 17);
    assert_eq!(sixteen.last(), Some(&0x01), "the number at the bottom");
    let seventeen = bytes(&lua, &nested(17));
    assert_eq!(seventeen.last(), Some(&0xc0), "a nil in its place");
}

#[test]
fn unpacking_reads_what_others_pack_and_refuses_the_rest() {
    let lua = lua();
    let unpacked = |hex: &[u8]| {
        let text = lua.create_string(hex).unwrap();
        lua.load("local t = {cmsgpack.unpack(...)} return t[1], select('#', cmsgpack.unpack(...))")
            .call::<(Value, i64)>(text)
    };
    let (big, count) = unpacked(&[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]).unwrap();
    assert_eq!(big, Value::Number(f64::from_bits(0x43F0_0000_0000_0000)));
    assert_eq!(count, 1);
    let (nil_key, _) = unpacked(&[0x81, 0xc0, 0x01]).unwrap();
    let Value::Table(table) = nil_key else {
        panic!("a table");
    };
    assert_eq!(
        table.pairs::<Value, Value>().count(),
        0,
        "a nil key is dropped"
    );
    assert!(unpacked(&[0xc1]).is_err(), "not a type");
    assert!(unpacked(&[0xcd, 0x01]).is_err(), "cut short");
    let tail = lua
        .load("local s = cmsgpack.pack(7) return cmsgpack.unpack_one(s, #s)")
        .eval::<mlua::MultiValue>()
        .unwrap();
    assert_eq!(
        tail.into_vec(),
        [Value::Integer(-1)],
        "from the end, nothing"
    );
    assert!(
        fails(&lua, "cmsgpack.unpack_one(cmsgpack.pack(7), 2)"),
        "past the end"
    );
    assert!(fails(&lua, "cmsgpack.unpack_limit(cmsgpack.pack(7), -1)"));
    let limited: (i64, i64, i64) = lua
        .load("return cmsgpack.unpack_limit(cmsgpack.pack(1, 2, 3), 2)")
        .eval()
        .unwrap();
    assert_eq!(limited, (2, 1, 2));
}

#[test]
fn json_escapes_numbers_and_nesting_follow_cjson() {
    let lua = lua();
    let encoded = |value: &str| {
        String::from_utf8(bytes(&lua, &format!("return cjson.encode({value})"))).unwrap()
    };
    assert_eq!(encoded("'\"\\\\\\b\\t\\f\\r'"), r#""\"\\\b\t\f\r""#);
    assert_eq!(encoded("1e14"), "1e+14");
    assert_eq!(encoded("1e13"), "10000000000000");
    assert_eq!(encoded("0.0001"), "0.0001");
    assert_eq!(
        encoded("{[1] = 1, [10] = 2}"),
        "[1,null,null,null,null,null,null,null,null,2]"
    );
    assert_eq!(
        encoded("{[1] = 1, [3] = 1, [5] = 1, [7] = 1, [9] = 1, [11] = 1}"),
        "[1,null,1,null,1,null,1,null,1,null,1]"
    );
    assert!(fails(&lua, "cjson.encode({[1] = 1, [11] = 1})"), "sparse");
    assert_eq!(
        encoded("{[1] = 1, [3] = 1, [5] = 1, [7] = 1, [9] = 1, [12] = 1}"),
        "[1,null,1,null,1,null,1,null,1,null,null,1]",
        "twice as large as full"
    );
    let both = encoded("{a = 1, b = 2}");
    assert!(
        both == r#"{"a":1,"b":2}"# || both == r#"{"b":2,"a":1}"#,
        "{both}"
    );
    let nested = |depth: usize| {
        format!("local t = 1 for _ = 1, {depth} do t = {{t}} end return cjson.encode(t)")
    };
    assert!(lua.load(nested(128)).exec().is_ok(), "128 deep");
    assert!(fails(&lua, &nested(129)), "deeper");
    let decoded: (bool, f64, i64, String) = lua
        .load("local t = cjson.decode('[true, 18446744073709551615, -3, \"x\"]') return t[1], t[2], t[3], t[4]")
        .eval()
        .unwrap();
    assert_eq!(
        decoded,
        (
            true,
            f64::from_bits(0x43F0_0000_0000_0000),
            -3,
            "x".to_owned()
        )
    );
    assert!(fails(&lua, "cjson.decode('[1] 2')"), "trailing");
}

#[test]
fn bit_ors_unlike_it_xors() {
    let lua = lua();
    let ored: i64 = lua.load("return bit.bor(3, 5)").eval().unwrap();
    assert_eq!(ored, 7);
    let hexed: (String, String) = lua
        .load("return bit.tohex(255, 0), bit.tohex(-1, -9)")
        .eval()
        .unwrap();
    assert_eq!(hexed, (String::new(), "FFFFFFFF".to_owned()));
}
