"""A private leaf may come from one Rust object and must not become a public ABI."""

import unittest

from v2_leaf import SYMBOL, check_dependency, check_image, check_owner, standalone_artifact


class LeafTests(unittest.TestCase):
    def test_only_the_isolated_feature_can_supply_the_standalone_leaf(self):
        target = dict(name="v2_leaf", crate_types=["staticlib"])
        product = dict(reason="compiler-artifact", target=target, features=["leaf-fixture"])
        self.assertIs(standalone_artifact([product]), product)
        for features in ([], ["native"], ["leaf-fixture", "native"], ["default", "leaf-fixture"]):
            with self.subTest(features=features), self.assertRaisesRegex(ValueError, "features"):
                standalone_artifact([dict(product, features=features)])
        wrong = dict(product, target=dict(target, crate_types=["rlib"]))
        for messages in ([], [wrong], [product, product]):
            with self.subTest(messages=messages), self.assertRaisesRegex(ValueError, "example"):
                standalone_artifact(messages)

    def test_only_one_matching_rust_object_can_define_the_leaf(self):
        for name in ("v2_leaf", "ito_lt_sys"):
            line = f"/build root/lib.a:{name}-abcd.0.rcgu.o:00000000 T {SYMBOL}"
            check_owner(line, name)
            for wrong in ("", line + "\n" + line, line.replace(" T ", " W "),
                          line.replace(name + "-", "wrong-"), line.replace(".rcgu.o", ".cpp.o")):
                with self.subTest(symbol=wrong), self.assertRaises(ValueError):
                    check_owner(wrong, name)

    def test_missing_unresolved_duplicate_and_exported_leaves_fail_the_image_check(self):
        line = f"00000100 t {SYMBOL}"
        check_image(line, "", True)
        check_image("", "", False)
        for symbols, exported in (("", ""), (line + "\n" + line, ""), (f"   U {SYMBOL}", ""),
                                  (line, line.replace(" t ", " T "))):
            with self.subTest(symbol=symbols), self.assertRaises(ValueError):
                check_image(symbols, exported, True)

    def test_a_different_digest_version_does_not_prove_the_pinned_implementation(self):
        artifact = dict(reason="compiler-artifact", package_id="registry#sha2@0.11.3")
        check_dependency([artifact])
        for changed in (dict(package_id="registry#sha2@0.10.9"), dict(reason="compiler-message")):
            with self.assertRaises(ValueError):
                check_dependency([{**artifact, **changed}])
