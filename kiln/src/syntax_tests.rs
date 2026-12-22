use crate::syntax::lower;

fn check(src: &str, expected: &str) {
    let lowered = lower(src).unwrap();
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(clean(&lowered.text), clean(expected));
    assert_eq!(lowered.text.lines().count(), src.lines().count());
    full_moon::parse_fallible(&lowered.text, full_moon::LuaVersion::luau())
        .into_result()
        .unwrap();
}

#[test]
fn consumes_one_expression_and_keeps_comments_and_types() {
    check(
        "local f = (a: number, b: number) => a + b * 3 -- sum\nlocal g = x => y => x or y\nreturn f, g",
        "local f = function(a: number, b: number) return a + b * 3 end -- sum\nlocal g = function(x) return function(y) return x or y end end\nreturn f, g",
    );
    check(
        "return map(items, (x) => if x > 0 then x else -x, () => ({ok=true}))",
        "return map(items, function(x) return if x > 0 then x else -x end, function() return ({ok=true}) end)",
    );
    check(
        "return (fn: (number) -> number) => { local n = fn(3); return () => n }",
        "return function(fn: (number) -> number) local n = fn(3); return function() return n end end",
    );
}

#[test]
fn literal_arrows_are_data() {
    let src = r#"-- () => nothing
local examples = {"x => y", [=[() => 42]=], `x => y`}
return <TextLabel>don't change () => 3</TextLabel>"#;
    assert_eq!(lower(src).unwrap().text, src);
}

#[test]
fn maps_errors_to_original_utf8_bytes_after_multiple_edits() {
    let src = "local React = require(script.Parent.React)\nlocal f = (x) => x; local g = () => 'π'; return <Frame Bogus={2} />";
    let lowered = lower(src).unwrap();
    let err = luaux::compile_verified(&lowered.text, &luaux::Element, &luaux::Config::default())
        .unwrap_err();
    assert_eq!(lowered.remap(err).offset, src.find("Bogus").unwrap());
}

#[test]
fn invalid_arrows_report_errors() {
    for src in [
        "return () =>",
        "local f = (1) => 3",
        "local f = () => { print(1)",
        "return () => { 42 }",
    ] {
        assert!(lower(src).is_err(), "{src}");
    }
}

#[test]
fn emits_only_locals_for_typed_bindings_and_functions() {
    check(
        "const x: number = 1\nlet total: number\nlet count = 0\nconst a, b = pair()\nconst function tick() count += 1 end",
        "local x: number = 1\nlocal total: number\nlocal count = 0\nlocal a, b = pair()\nlocal function tick() count += 1 end",
    );
    assert!(lower("const missing: number").is_err());
    assert!(lower("const a,b = 1").is_err());
}

#[test]
fn checks_rebinding_in_the_correct_scope() {
    for src in [
        "const x=1; x=2",
        "const x=1; let f = () => { x += 1 }",
        "const x, z = pair(); let y; y, x = 2, 3",
        "const function x() end; function x() end",
        "const x=1; do let x=2; x=3 end; x=4",
        "const x=1; let x = () => { x = 2 }",
        "repeat const x=1 until (function() x=2 end)()",
    ] {
        let err = lower(src).err().expect(src);
        assert!(
            err.message.contains("cannot reassign const"),
            "{src}: {err}"
        );
        assert_eq!(&src[err.offset..err.offset + err.length], "x");
    }
    let ok = r#"const x = {}
        x.field = 1
        x[1] = 2
        function x:method() self.field = 2 end
        do let x = 1; x += 1 end
        if enabled then local x; x = 2 end
        for x = 1, 5 do x += 1 end
        for k, x in items do x = k end
        let f = (x) => { x = 2 }
        local function x() end
        x = nil"#;
    lower(ok).unwrap();
}

#[test]
fn tracks_jsx_callbacks_without_touching_text_or_identifiers() {
    let src = r#"const React = require(script.React)
let active = false
const locked = true
const Button = () => <Frame>
    <TextButton Activated={() => { active = true; locked = false }} />
</Frame>"#;
    let e = lower(src).err().unwrap();
    assert_eq!(e.offset, src.rfind("locked").unwrap());
    let valid = src.replace("locked = false", "let locked = false; locked = true");
    let lowered = lower(&valid).unwrap();
    luaux::compile_verified(&lowered.text, &luaux::Element, &luaux::Config::default()).unwrap();
    let raw = r#"-- const ignored = false
local let = {let=1, const=2}
local word = "let literal = 1"
local saved = let
print(let.let, let.const)
return <TextLabel>const let = unchanged</TextLabel>"#;
    assert_eq!(lower(raw).unwrap().text, raw);
}

#[test]
fn bracket_bindings_preserve_multiple_returns_and_comments() {
    check("const[a,b] = pair()", "local a,b = pair()");
    check(
        "const [count, setCount] = React.useState(0)\nlet [a, b] = pair()\na += b",
        "local count, setCount = React.useState(0)\nlocal a, b = pair()\na += b",
    );
    check(
        "const [, set] = hook()\nlet [a, , last,] = triple()",
        "local _, set = hook()\nlocal a, _, last = triple()",
    );
    check(
        "const [\n a, -- first\n b,\n] = values()\nconst [x] = one()",
        "local\n a, -- first\n b\n = values()\nlocal x = one()",
    );
    check(
        "const Counter = () => { const [n, set] = hook(); return () => set(n+1) }",
        "local Counter = function() local n, set = hook(); return function() return set(n+1) end end",
    );
}

#[test]
fn bracket_bindings_keep_source_positions_and_const_rules() {
    let src = "const [count, setCount] = React.useState(0)\nreturn <TextButton Activated={() => { setCount = nil }} />";
    let err = lower(src).err().unwrap();
    assert!(err.message.contains("cannot reassign const 'setCount'"));
    assert_eq!(err.offset, src.rfind("setCount").unwrap());
    let src =
        "const [count, setCount] = hook()\nlet [x, y] = parse()\nreturn setCount(count + x + y)";
    let output = lower(src).unwrap();
    for name in ["count", "setCount", "hook", "x", "y", "parse"] {
        assert_eq!(
            output.original(output.text.find(name).unwrap()),
            src.find(name).unwrap()
        );
    }
    for bad in [
        "const [] = empty()",
        "let [a b] = pair()",
        "const [a, a] = pair()",
        "const [a, ...rest] = foo()",
        "let [a, b = pair()",
    ] {
        assert!(lower(bad).is_err(), "{bad}");
    }
}

#[test]
fn bracket_syntax_ignores_text_and_ordinary_subscripts() {
    let src = r#"-- const [a, b] = f()
local let = {}
let[key] = obj.let[key]
let[index + 1] = value
let[f(a, b)] = other
obj.const[name] = "let [x, y] = hello()"
return <TextLabel>const [count, setCount] = hook()</TextLabel>"#;
    assert_eq!(lower(src).unwrap().text, src);
}

#[test]
fn object_fields_are_read_once_in_order() {
    check(
        "const { name, price } = getItem() -- once\nreturn name, price",
        "local __kiln0 = getItem(); local name, price = __kiln0.name, __kiln0.price -- once\nreturn name, price",
    );
    check(
        "let{cost: price, id,} = if ok then left() else right()\nprice += 1",
        "local __kiln0 = if ok then left() else right(); local price, id = __kiln0.cost, __kiln0.id\nprice += 1",
    );
    check(
        "local __kiln0 = 1\nconst {\n item, -- keep\n id: key,\n} = item\nreturn key",
        "local __kiln0 = 1\nlocal\n __kiln_0 -- keep\n \n = item; local item, key = __kiln_0.item, __kiln_0.id\nreturn key",
    );
    check(
        "const Card = p => { const {name} = p; return name }",
        "local Card = function(p) local __kiln0 = p; local name = __kiln0.name; return name end",
    );
}

#[test]
fn object_fields_preserve_bindings_and_positions() {
    let src =
        "const {name, cost: price} = item\nreturn <TextButton Activated={() => { price += 1 }} />";
    let err = lower(src).err().unwrap();
    assert_eq!(err.offset, src.rfind("price").unwrap());
    assert!(err.message.contains("cannot reassign const 'price'"));
    let src = "const {name, cost: price} = getItem()\nreturn <TextLabel Text={name} />";
    let result = lower(src).unwrap();
    for name in ["name", "price", "getItem", "TextLabel"] {
        assert_eq!(
            result.original(result.text.find(name).unwrap()),
            src.find(name).unwrap()
        );
    }
    let src =
        "local let = print\nlet {name = 'test'}\nreturn <TextLabel>const {name} = p</TextLabel>";
    assert_eq!(lower(src).unwrap().text, src);
    for bad in [
        "const {} = item",
        "const {a, a} = item",
        "let {x: a, a} = item",
        "let {a:} = item",
        "const {a b} = item",
        "const {a, ...rest} = item",
        "let {a} = one, two",
        "const {a = 1} = item",
        "const {x: {a}} = item",
    ] {
        assert!(lower(bad).is_err(), "{bad}");
    }
}
