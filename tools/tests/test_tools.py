#!/usr/bin/env python3
"""Tests for the development tools: python tools/tests/test_tools.py"""
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

TOOLS = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
sys.path.insert(0, TOOLS)
sys.path.insert(0, os.path.join(TOOLS, "gate"))
sys.path.insert(0, os.path.join(TOOLS, "release"))

import changelog  # noqa: E402
import gate  # noqa: E402
import janitor  # noqa: E402
import net_tests  # noqa: E402
import privacy_scan  # noqa: E402

CARGO_OUT = """\
     Running unittests src/lib.rs (target-gate/release/deps/swrc_profiles-0123abcd.exe)

running 3 tests
test a::tests::one ... ok
test a::tests::two ... FAILED
test a::tests::three ... ignored, needs a GPU

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running tests/guest.rs (target-gate/release/deps/guest-99aa.exe)

running 2 tests
test real_libnx_hello ... ok
test svc_break_stops_the_program ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 1.00s

   Doc-tests swrc_profiles

running 1 test
test crates/swrc-profiles/src/lib.rs - x (line 3) ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s
"""


class GateParse(unittest.TestCase):
    def test_counts_per_crate_and_names(self):
        stems = {"swrc_profiles-0123abcd": ("swrc-profiles", "x.exe"), "guest-99aa": ("swrc-runtime", "g.exe")}
        p = gate.Parser(stems)
        for line in CARGO_OUT.splitlines(keepends=True):
            p.feed(line)
        self.assertEqual(p.crates["swrc-profiles"]["passed"], 2)  # 1 unit + 1 doc
        self.assertEqual(p.crates["swrc-profiles"]["failed"], 1)
        self.assertEqual(p.crates["swrc-profiles"]["ignored"], 1)
        self.assertEqual(p.crates["swrc-runtime"]["passed"], 2)
        self.assertEqual([f["test"] for f in p.failed], ["a::tests::two"])
        self.assertEqual(p.failed[0]["exe"], "x.exe")
        self.assertEqual(p.ignored, ["swrc-profiles: a::tests::three (needs a GPU)"])

    def test_not_run_lines_map_to_crates(self):
        d = tempfile.mkdtemp()
        try:
            log = os.path.join(d, "nr.txt")
            with open(log, "w") as f:
                f.write("NOT RUN\tguest-99aa\treal_libnx_hello\thomebrew\tnot built\n")
                f.write("NOT RUN\tguest-99aa\treal_libnx_hello\thomebrew\tnot built\n")  # twice: once
                f.write("something else\n")
            out = gate.read_not_run(log, {"guest-99aa": ("swrc-runtime", None)})
            self.assertEqual(out, [{"crate": "swrc-runtime", "test": "real_libnx_hello", "kind": "homebrew", "why": "not built"}])
        finally:
            shutil.rmtree(d)

    def test_result_lines(self):
        secs = [{"name": "tests", "status": "PASS-WITH-GAPS", "crates": {"a": dict(gate.new_counts(), passed=5, not_run=1)},
                 "not_run": ["a: t [gpu] none"], "skipped": [], "skipped_count": 0, "failed": [], "flaky": [], "ignored": []}]
        d = tempfile.mkdtemp()
        try:
            out = os.path.join(d, "r.txt")
            res, t = gate.write_result(out, {"commit": "abc"}, None, secs, [])
            self.assertEqual(res, "PASS-WITH-GAPS")
            text = open(out).read()
            self.assertIn("RESULT: PASS-WITH-GAPS", text)
            self.assertIn("a: t [gpu] none", text)
            secs[0]["status"] = "FAIL"
            self.assertEqual(gate.write_result(out, {}, None, secs, [])[0], "FAIL")
            integ = {"damaged": ["x.rs (all zero bytes)"], "changed": [], "fsck": "clean"}
            secs[0]["status"] = "PASS"
            self.assertEqual(gate.write_result(out, {}, integ, secs, [])[0], "FAIL")
        finally:
            shutil.rmtree(d)


class NetTests(unittest.TestCase):
    def test_strip_keeps_layout_and_hides_braces_in_strings(self):
        src = 'fn a() { let s = "}{"; // }\n /* { */ let c = \'{\'; }'
        out = net_tests.strip(src)
        self.assertEqual(len(out), len(src))
        self.assertEqual(out.count("{"), 1)
        self.assertEqual(out.count("}"), 1)

    def test_finds_direct_and_helper_binds(self):
        d = tempfile.mkdtemp()
        try:
            os.makedirs(os.path.join(d, "crates", "c", "src"))
            p = os.path.join(d, "crates", "c", "src", "net.rs")
            open(p, "w").write('''
fn helper() -> u16 { let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); 0 }
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct() { let _ = std::net::UdpSocket::bind("127.0.0.1:0"); }
    #[test]
    fn through_helper() { helper(); }
    #[test]
    fn no_port() { let s = "TcpListener"; }
}
''')
            fns = []
            net_tests.scan_file(p, os.path.join("crates", "c", "src", "net.rs"), fns)
            tests = {f["path"]: f for f in fns if f["test"]}
            self.assertEqual(set(tests), {"net::tests::direct", "net::tests::through_helper", "net::tests::no_port"})
            self.assertTrue(tests["net::tests::direct"]["direct"])
            self.assertIn("helper", tests["net::tests::through_helper"]["calls"])
            self.assertFalse(tests["net::tests::no_port"]["direct"])
        finally:
            shutil.rmtree(d)

    def test_the_known_port_tests_are_found(self):
        found = net_tests.scan()
        self.assertIn("gamestats::tests::end_to_end_with_a_local_server_and_a_stand_in_for_discord", found)
        self.assertIn("net::vsock::tests::tcp_connect_accept_send_recv", found)


class Privacy(unittest.TestCase):
    def scan(self, data, allow=()):
        import re
        sc = privacy_scan.Scanner(privacy_scan.BUILTIN + [("private 1", re.escape("secretname"))],
                                  [re.compile(a, re.I) for a in allow])
        sc.scan("x", data)
        return sc

    def test_builtin_classes(self):
        for bad in [b"C:\\Users\\someperson\\x", b"/home/someone/x", b"ping 192.168.4.2 now", b"100.70.1.2",
                    b"a@b.example.org", b"https://discord.com/api/webhooks/123/abc", b"host.tail1234.ts.net",
                    b"/mnt/a/tmp/x", b"has SecretName in it"]:
            self.assertGreater(self.scan(b"at " + bad + b" now").hits, 0, bad)
        for good in [b"C:\\Users\\Public\\x", b"/home/deck/x", b"10.0.0.256.1", b"/rustup/toolchains", b"/homeport/crates"]:
            self.assertEqual(self.scan(good).hits, 0, good)

    def test_wide_strings_in_binaries(self):
        data = b"\x00\x01MZ" + "C:\\Users\\someone\\a.rs".encode("utf-16-le") + b"\xff\x00"
        self.assertGreater(self.scan(data).hits, 0)

    def test_allow_must_overlap_the_hit(self):
        sc = self.scan(b"Version=10.0.0.0, and 10.1.2.3", allow=[r"Version=10\.0\.0\.0"])
        self.assertEqual(sc.hits, 1)
        self.assertEqual(sc.allowed, 1)

    def test_scan_needs_the_private_file(self):
        r = subprocess.run([sys.executable, os.path.join(TOOLS, "release", "privacy_scan.py"),
                            "--patterns", os.path.join(tempfile.gettempdir(), "no-such-file.txt"), __file__],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)
        self.assertIn("NOT RUN", r.stdout)


class Changelog(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()
        self.old = changelog.CHANGES
        changelog.CHANGES = self.d

    def tearDown(self):
        changelog.CHANGES = self.old
        shutil.rmtree(self.d)

    def write(self, name, text):
        open(os.path.join(self.d, name), "w").write(text)

    def test_good_and_bad_fragments(self):
        self.write("a.md", "---\nkind: game\nneeds_prepare_again: Kirby\n---\n- **Kirby.** Plays.\n")
        self.write("b.md", "---\nkind: nonsense\n---\nno list\n")
        self.write("README.md", "ignored")
        frags, errors = changelog.load_all()
        self.assertEqual([f["name"] for f in frags], ["a.md", "b.md"])
        self.assertEqual(len(errors), 2)
        notes = changelog.notes("1.0", frags[:1])
        self.assertIn("games to prepare again: Kirby", notes)

    def test_sorting_and_internal_left_out(self):
        self.write("z.md", "---\nkind: fix\n---\n- **Fix.**\n")
        self.write("y.md", "---\nkind: game\n---\n- **Game.**\n")
        self.write("x.md", "---\nkind: internal\n---\n- **Tools.**\n")
        frags, errors = changelog.load_all()
        self.assertFalse(errors)
        sec = changelog.section("1.0", "1 January 2027", "", frags)
        self.assertLess(sec.index("Game"), sec.index("Fix"))
        self.assertNotIn("Tools", sec)


class Janitor(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp()

    def tearDown(self):
        shutil.rmtree(self.d, ignore_errors=True)

    def settings(self):
        return {"builds_root": os.path.join(self.d, "b"), "rig_root": os.path.join(self.d, "r"),
                "temp_dirs": [os.path.join(self.d, "t")], "protected": [janitor.norm(os.path.join(self.d, "r", "live"))],
                "merged_into": [], "drives": []}

    def touch(self, *parts, age=0, data=b"x"):
        p = os.path.join(self.d, *parts)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, "wb").write(data)
        if age:
            t = time.time() - age
            os.utime(p, (t, t))
        return p

    def test_classes_and_protection(self):
        s = self.settings()
        old = 3 * 86400
        # 2: generated C beside an older... newer module -> deleted; C newer than module -> held
        self.touch("r", "g1", "recomp", "swrc_funcs_0.c", age=old)
        self.touch("r", "g1", "recomp", "swrc_funcs_0.obj", age=old)
        self.touch("r", "g1", "recomp", "game.dll", age=old - 10)
        self.touch("r", "g2", "recomp", "game.dll", age=old)
        self.touch("r", "g2", "recomp", "swrc_funcs_0.c", age=old - 10)
        # protected: never
        self.touch("r", "live", "recomp", "game.dll", age=old)
        self.touch("r", "live", "recomp", "swrc_funcs_0.c", age=old)
        self.touch("r", "live", "shots", "f.bmp", age=old)
        # 3: old bmp yes, fresh bmp no
        self.touch("r", "g1", "shots", "old.bmp", age=old)
        self.touch("r", "g3", "shots", "new.bmp")
        # 4: old test temp folder yes, other names no
        self.touch("t", "swrc-hb-hello-1", "x.c", age=old)
        self.touch("t", "mydata", "x.c", age=old)
        self.touch("t", "swrc-hb-new-2", "x.c")
        t = time.time() - old
        os.utime(os.path.join(self.d, "t", "swrc-hb-hello-1"), (t, t))
        os.utime(os.path.join(self.d, "t", "mydata"), (t, t))
        cands, held = janitor.candidates(s, [], {}, [], sizes=True)
        got = {(c[0][0], os.path.relpath(c[1], self.d).replace("\\", "/")) for c in cands}
        self.assertEqual(got, {("2", "r/g1/recomp"), ("3", "r/g1/shots"), ("4", "t/swrc-hb-hello-1")})
        self.assertTrue(any("g2" in h[0] for h in held))

    def test_links_are_never_followed(self):
        if os.name != "nt":
            self.skipTest("junctions are Windows only")
        s = self.settings()
        old = 3 * 86400
        target = os.path.join(self.d, "library", "game")
        os.makedirs(target)
        self.touch("library", "game", "shots", "f.bmp", age=old)
        os.makedirs(os.path.join(self.d, "r", "rig"))
        link = os.path.join(self.d, "r", "rig", "game")
        subprocess.run(["cmd", "/c", "mklink", "/J", link, target], capture_output=True, check=True)
        cands, held = janitor.candidates(s, [], {}, [], sizes=True)
        self.assertEqual(cands, [])
        self.assertEqual(janitor.link_targets([os.path.join(self.d, "r")]), [janitor.norm(target)])
        os.rmdir(link)

    def test_in_use_and_protected(self):
        s = self.settings()
        p = os.path.join(self.d, "b", "x-target")
        self.assertTrue(janitor.in_use(p, [janitor.norm_cmd(f"cargo build --target-dir {p}")]))
        self.assertTrue(janitor.in_use(p, None))
        self.assertFalse(janitor.in_use(p, ["something else"]))
        self.assertTrue(janitor.protected(os.path.join(self.d, "r", "live", "a"), s))
        self.assertFalse(janitor.protected(os.path.join(self.d, "r", "lively"), s))
        self.assertFalse(janitor.inside_roots(os.path.join(self.d, "elsewhere"), s))


if __name__ == "__main__":
    unittest.main(verbosity=1)
