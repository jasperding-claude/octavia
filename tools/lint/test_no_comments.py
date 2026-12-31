import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("no_comments", Path(__file__).with_name("no-comments.py"))
nc = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(nc)


def found(source, lang):
    return list(nc.comments(source, lang))


class Rust(unittest.TestCase):
    def test_line_doc_and_block_comments(self):
        src = "fn a() {}\n// x\n/// doc\n//! inner\n/* b */\nfn c() {} // tail\n"
        self.assertEqual(found(src, "rs"), [2, 3, 4, 5, 6])

    def test_nested_block_comment(self):
        self.assertEqual(found("/* a /* b */ c */\nfn x() {}\n", "rs"), [1, 1])

    def test_strings_chars_and_lifetimes_are_not_comments(self):
        src = (
            'let u = "http://x//y";\n'
            "let r = r##\"// raw \"# still\"##;\n"
            "let b = br\"/* bytes */\";\n"
            "let c = '/';\n"
            "fn f<'a>(x: &'a str) -> &'a str { x }\n"
            'let q = "\\"// escaped quote\";\n'
        )
        self.assertEqual(found(src, "rs"), [])

    def test_attributes_are_kept(self):
        self.assertEqual(found("#![deny(warnings)]\n#[derive(Debug)]\nstruct A;\n", "rs"), [])


class Dart(unittest.TestCase):
    def test_comments(self):
        self.assertEqual(found("void a() {}\n// x\n/// doc\nint b = 1; /* y */\n", "dart"), [2, 3, 4])

    def test_ignore_directives_are_kept(self):
        src = "// ignore_for_file: avoid_print\nvoid a() {\n  // ignore: unused_local_variable\n}\n"
        self.assertEqual(found(src, "dart"), [])

    def test_strings(self):
        src = (
            "var a = 'http://x';\n"
            "var b = r'// raw';\n"
            'var c = """\n// inside triple\n""";\n'
            "var d = 'x ${'// nested'} y';\n"
        )
        self.assertEqual(found(src, "dart"), [])

    def test_comment_inside_interpolation(self):
        self.assertEqual(found("var d = 'x ${1 /* c */} y';\n", "dart"), [1])


class OtherSlashLanguages(unittest.TestCase):
    def test_csharp_verbatim_and_interpolated(self):
        src = 'var a = @"C:\\// not";\nvar b = $"{x} // not";\n// yes\n'
        self.assertEqual(found(src, "cs"), [3])

    def test_javascript_template(self):
        src = "const a = `// not ${b /* yes */}`;\n"
        self.assertEqual(found(src, "js"), [1])

    def test_proto_and_cpp_raw_string(self):
        self.assertEqual(found("message A {} // x\n", "proto"), [1])
        self.assertEqual(found('auto s = R"(// not)";\n', "cpp"), [])


class Python(unittest.TestCase):
    def test_comments_and_docstrings(self):
        src = '#!/usr/bin/env python3\n"""Module doc."""\nx = 1  # tail\n\ndef f():\n    """Doc."""\n    return "# not"\n'
        self.assertEqual(found(src, "py"), [2, 3, 6])

    def test_type_ignore_is_kept(self):
        self.assertEqual(found("import x  # type: ignore\n", "py"), [])


class Shell(unittest.TestCase):
    def test_comments(self):
        src = "#!/usr/bin/env bash\n# x\necho a # tail\necho b\n"
        self.assertEqual(found(src, "sh"), [2, 3])

    def test_not_comments(self):
        src = (
            "echo \"# not\" '# not'\n"
            "n=$#\n"
            "len=${#var}\n"
            "echo a#b\n"
            "cat <<'EOF'\n# in heredoc\nEOF\n"
            "cat <<EOF\n# also heredoc\nEOF\n"
        )
        self.assertEqual(found(src, "sh"), [])

    def test_shellcheck_directive_is_kept(self):
        self.assertEqual(found("# shellcheck source=lib.sh\n. lib.sh\n", "sh"), [])

    def test_dockerfile(self):
        self.assertEqual(found("# syntax=docker/dockerfile:1\n# note\nFROM x\n", "docker"), [2])


class Config(unittest.TestCase):
    def test_yaml_comments_and_strings(self):
        src = "# top\na: 1 # tail\nb: '# not'\nc: \"x # not\"\nd: x#y\n"
        self.assertEqual(found(src, "yml"), [1, 2])

    def test_yaml_block_scalar_data_is_not_checked(self):
        src = "text: |\n  # data line\n  more\nnext: 1\n"
        self.assertEqual(found(src, "yml"), [])

    def test_yaml_run_block_is_checked_as_shell(self):
        src = "steps:\n  - run: |\n      echo a\n      # comment\n      echo '# not'\n  - name: x\n"
        self.assertEqual(found(src, "yml"), [4])

    def test_yaml_run_block_at_end_of_file(self):
        self.assertEqual(found("jobs:\n  run: |\n    # last\n", "yml"), [3])

    def test_toml(self):
        src = "# top\n[a]\nb = \"# not\" # tail\nc = '''\n# not\n'''\n"
        self.assertEqual(found(src, "toml"), [1, 3])

    def test_gitignore(self):
        self.assertEqual(found("# x\ntarget/\n\\#literal\n", "gitignore"), [1])


class Files(unittest.TestCase):
    def test_language_detection(self):
        self.assertEqual(nc.language(Path("a/b.rs")), "rs")
        self.assertEqual(nc.language(Path("Dockerfile.dev")), "docker")
        self.assertEqual(nc.language(Path("x/.gitignore")), "gitignore")
        self.assertIsNone(nc.language(Path("README.md")))
        self.assertIsNone(nc.language(Path("a.pbxproj")))

    def test_main_reports_and_skips_poc(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            (root / "poc").mkdir()
            (root / "poc" / "a.rs").write_text("// frozen\n")
            (root / "ok.rs").write_text("fn a() {}\n")
            (root / "bad.sh").write_text("#!/bin/sh\n# x\n")
            (root / "notes.md").write_text("# heading\n")
            (root / "app" / "linux" / "flutter").mkdir(parents=True)
            (root / "app" / "linux" / "flutter" / "generated_plugin_registrant.h").write_text("// Generated file\n")
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            result = subprocess.run(
                ["python3", str(Path(__file__).with_name("no-comments.py"))],
                cwd=root, capture_output=True, text=True,
            )
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout.strip(), "bad.sh:2: comment")
            os.remove(root / "bad.sh")
            subprocess.run(["git", "add", "-A"], cwd=root, check=True)
            clean = subprocess.run(
                ["python3", str(Path(__file__).with_name("no-comments.py"))],
                cwd=root, capture_output=True, text=True,
            )
            self.assertEqual(clean.returncode, 0, clean.stdout)


if __name__ == "__main__":
    unittest.main()
