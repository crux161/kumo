#J974_r41_001
"""Keep the parity scanner from losing declarations in comments, literals or macros."""
import json
from pathlib import Path
import tempfile
import unittest

import inventory


class InventoryTests(unittest.TestCase):
    def scan(self, source):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            path = root / "redox-rt/src/proc.rs"
            path.parent.mkdir(parents=True)
            path.write_text(source)
            previous = inventory.ROOT
            try:
                inventory.ROOT = root
                groups = json.loads((inventory.HERE / "parity.json").read_text())["families"]
                return inventory.discover(["redox-rt/src/proc.rs"], groups)
            finally:
                inventory.ROOT = previous

    def test_comments_and_literals_do_not_invent_operations(self):
        result = self.scan('''// pub invalid
/* outer pub invalid /* nested pub invalid */ */
const TEXT: &str = r###"pub invalid; asmfunction!(fake: ["x"]);"###;
const QUOTED: &str = "escaped \\"pub invalid";
const CHAR: char = '"';
pub fn fork_impl() {}''')
        self.assertEqual([item["name"] for item in result["items"]], ["fork_impl"])
        self.assertEqual(result["items"][0]["line"], 6)

    def test_unknown_public_syntax_fails_closed(self):
        with self.assertRaisesRegex(ValueError, "unclassified public syntax"):
            self.scan("pub new_unhandled_syntax Thing;")

    def test_unterminated_nested_comment_fails(self):
        with self.assertRaisesRegex(ValueError, "unterminated block comment"):
            self.scan("/* outer /* nested */ pub fn hidden() {}")

    def test_restricted_visibility_fields_and_context_are_accounted(self):
        result = self.scan("pub struct ForkState { pub(crate) pid: u64 }\n"
                           "impl ForkState { pub unsafe extern \"C\" fn child() {} }\n"
                           "pub static mut CURRENT: u64 = 0;\n"
                           "pub use self::{ForkState as State, CURRENT};")
        items = result["items"]
        self.assertEqual([item["kind"] for item in items], ["struct", "field", "fn", "static", "use"])
        self.assertEqual(items[1]["context"], "struct ForkState")
        self.assertEqual(items[2]["context"], "impl ForkState")
        self.assertEqual(items[3]["name"], "CURRENT")
        self.assertIn("CURRENT", items[4]["name"])

    def test_macros_exports_and_configurations_remain_visible(self):
        result = self.scan('''#[macro_export]
macro_rules! asmfunction { ($name:ident) => { pub unsafe fn $name() {} }; }
#[cfg_attr(target_arch = "aarch64", inline)]
#[cfg(feature = "proc")]
asmfunction!(fork_entry: ["pub invalid"]);
''')
        self.assertEqual([item["kind"] for item in result["items"]],
                         ["macro-template", "macro-export", "assembly-export"])
        self.assertEqual(result["items"][2]["name"], "fork_entry")
        self.assertEqual([cfg["attribute"] for cfg in result["configurations"]],
                         ['#[cfg_attr(target_arch = "aarch64", inline)]', '#[cfg(feature = "proc")]'])


if __name__ == "__main__":
    unittest.main()
