//! FixScript interpreter used by CyberDog.
//!
//! This is a tree-walking implementation of the base language plus the class
//! syntax the bundled scripts need. It does not execute upstream `classes.fix`.

mod ast;
mod error;
mod lexer;
mod parser;
mod value;
mod vm;

pub use error::LangError;
pub use value::{Key, Value};
pub use vm::{compile, compile_with, Host, Program};

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> Value {
        let program = compile("test.fix", src).unwrap_or_else(|err| panic!("{err}"));
        program
            .call(&mut (), "main", &[])
            .unwrap_or_else(|err| panic!("{err}"))
    }

    fn run_err(src: &str) -> String {
        let program = compile("test.fix", src).unwrap_or_else(|err| panic!("{err}"));
        program
            .call(&mut (), "main", &[])
            .expect_err("expected a runtime error")
            .message
    }

    fn as_int(v: &Value) -> i32 {
        v.as_int().unwrap_or_else(|| panic!("expected int, got {}", v.to_display()))
    }

    #[test]
    fn arithmetic_precedence_and_overflow() {
        let v = run(
            r#"
            function main() {
                var a = 2 + 3 * 4;
                var b = (2 + 3) * 4;
                var c = 1 << 4;
                var d = -8 >> 1;
                var e = -8 >>> 1;
                if (a != 14 || b != 20) { return 0, error("precedence"); }
                if (c != 16) { return 0, error("shift"); }
                if (d != -4) { return 0, error("arith shift"); }
                return 1;
            }
            "#,
        );
        assert_eq!(as_int(&v), 1);
        let msg = run_err(
            r#"
            function main() {
                return 2147483647 + 1;
            }
            "#,
        );
        assert!(msg.contains("overflow"), "{msg}");
        let _ = e_unused();
    }

    fn e_unused() -> i32 {
        // Logical shift of a negative value must not equal an arithmetic shift.
        let v = run(
            r#"
            function main() {
                return -8 >>> 1;
            }
            "#,
        );
        as_int(&v)
    }

    #[test]
    fn unsigned_shift_differs_from_arithmetic() {
        let logical = e_unused();
        assert_ne!(logical, -4);
        assert!(logical > 0, "{logical}");
    }

    #[test]
    fn strings_substring_index_and_append() {
        let v = run(
            r#"
            use "classes";
            function main() {
                var s = "CyberDog";
                var part = s.substring(0, 5);
                var idx = s.search_char('D');
                s[] = '!';
                if (part != "Cyber") { return 0, error("substring"); }
                if (idx != 5) { return 0, error("search"); }
                if (s != "CyberDog!") { return 0, error("append"); }
                if (s[0] != 'C') { return 0, error("index"); }
                return s.length;
            }
            "#,
        );
        assert_eq!(as_int(&v), 9);
    }

    #[test]
    fn arrays_and_ordered_hashes() {
        let v = run(
            r#"
            use "classes";
            function main() {
                var xs = [10, 20, 30];
                xs[] = 40;
                var total = 0;
                var i = 0;
                while (i < length(xs)) {
                    total = total + xs[i];
                    i = i + 1;
                }
                var bag = {};
                bag{"b"} = 2;
                bag{"a"} = 1;
                var keys = hash_keys(bag);
                if (keys[0] != "b" || keys[1] != "a") { return 0, error("order"); }
                if (hash_get(bag, "a") != 1) { return 0, error("get"); }
                return total;
            }
            "#,
        );
        assert_eq!(as_int(&v), 100);
    }

    #[test]
    fn recursion_loops_and_const_groups() {
        let v = run(
            r#"
            const { OBJ_A, OBJ_B, OBJ_SIZE };
            function fact(n) {
                if (n <= 1) { return 1; }
                return n * fact(n - 1);
            }
            function main() {
                var sum = 0;
                for (var i = 0; i < 4; i++) {
                    sum = sum + i;
                }
                var xs = [1, 2, 3];
                foreach (var n in xs) {
                    sum = sum + n;
                }
                if (OBJ_A != 0 || OBJ_B != 1 || OBJ_SIZE != 2) {
                    return 0, error("const group");
                }
                return fact(5) + sum;
            }
            "#,
        );
        // fact(5) = 120, for sum = 0+1+2+3 = 6, foreach = 6, total 132
        assert_eq!(as_int(&v), 132);
    }

    #[test]
    fn classes_methods_and_short_circuit() {
        let v = run(
            r#"
            use "classes";
            function side() {
                return 1, error("should not run");
            }
            function main() {
                var s = "ab";
                s += "c";
                var n = 0;
                var kept = 0 || "kept";
                var skipped = 1 || side();
                if (s != "abc") { return 0, error("concat"); }
                if (kept != "kept") { return 0, error("or value"); }
                if (skipped != 1) { return 0, error("short circuit"); }
                if (!n) { return s.length; }
                return 0;
            }
            "#,
        );
        assert_eq!(as_int(&v), 3);
    }

    #[test]
    fn second_return_propagates_when_ignored() {
        let msg = run_err(
            r#"
            function boom() {
                return 0, error("nope");
            }
            function main() {
                var a = boom();
                return a;
            }
            "#,
        );
        assert!(msg.contains("nope"), "{msg}");

        let v = run(
            r#"
            function boom() {
                return 7, error("nope");
            }
            function main() {
                var (a, b) = boom();
                if (a != 7) { return 0, error("value"); }
                return 1;
            }
            "#,
        );
        assert_eq!(as_int(&v), 1);
    }

    #[test]
    fn float_brace_and_concat_brace() {
        let v = run(
            r#"
            use "classes";
            function main() {
                var level = 2;
                var n = {level * 56};
                var s = {(level * 56)};
                if (n != 112.0) { return 0, error("float"); }
                if (s != "112") { return 0, error("concat " + s); }
                return 1;
            }
            "#,
        );
        assert_eq!(as_int(&v), 1);
    }

    #[test]
    fn host_element_mutation() {
        struct Dom {
            text: String,
        }
        impl Host for Dom {
            fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>, String> {
                if name == "get_text" {
                    return Ok(Some(Value::str(self.text.clone())));
                }
                if name == "set_text" {
                    self.text = args.first().and_then(|v| v.borrow_str()).unwrap_or_default();
                    return Ok(Some(Value::Int(1)));
                }
                Ok(None)
            }
        }
        let src = r#"
            use "classes";
            function main() {
                set_text(get_text() + "!");
                return get_text();
            }
        "#;
        let program = compile("dom.fix", src).unwrap();
        let mut dom = Dom { text: "hi".into() };
        let value = program.call(&mut dom, "main", &[]).unwrap();
        assert_eq!(value.borrow_str().as_deref(), Some("hi!"));
        assert_eq!(dom.text, "hi!");
    }

    #[test]
    fn statement_expression_squares() {
        let v = run(
            r#"
            function sq(n) { return n * n; }
            function main() {
                var n = { var a = sq(6); = a };
                return n;
            }
            "#,
        );
        assert_eq!(as_int(&v), 36);
    }
}
