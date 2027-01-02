"""Check all three linkage policies without installing a cross compiler or libtorrent."""

from pathlib import Path
import re
import struct
import tempfile
import unittest

from linkage import check_linkage, check_session_plugins


# The pinned Apple verifier is part of the actual managed capacity image.
APPLE_VERIFY = ("0000000001234567 T <rustls_platform_verifier::verification::apple::Verifier "
                "as rustls::verify::ServerCertVerifier>::verify_server_cert\n")
APPLE_IMPORTS = """                 U _SecCertificateCopySubjectSummary
                 U _SecCertificateCreateWithData
                 U _SecCopyErrorMessageString
                 U _SecPolicyCreateSSL
                 U _SecTrustCreateWithCertificates
                 U _SecTrustEvaluateWithError
                 U _SecTrustSetAnchorCertificates
                 U _SecTrustSetAnchorCertificatesOnly
                 U _SecTrustSetOCSPResponse
                 U _SecTrustSetVerifyDate
"""
APPLE_BINDINGS = "".join(f"  (undefined) external {line.split()[1]} (from Security)\n"
                         for line in APPLE_IMPORTS.splitlines())

MAC_SYMBOLS = """0000000100005000 T _ito_lt_abi_version
0000000100005010 t libtorrent::version()
0000000100005020 t libtorrent::session::session()
0000000100005030 T _ito_lt_session_open
0000000100005040 T _ito_lt_session_post_stats
0000000100005050 T _ito_lt_session_poll
0000000100005060 T _ito_lt_session_close
0000000000125500 T libtorrent::dht::dht_tracker::send_packet(...)
"""
ELF_SYMBOLS = """0000000000125000 t ito_lt_abi_version
0000000000125010 T libtorrent::version()
0000000000125020 T libtorrent::session::session()
0000000000125030 T ito_lt_session_open
0000000000125040 T ito_lt_session_post_stats
0000000000125050 T ito_lt_session_poll
0000000000125060 T ito_lt_session_close
0000000000125500 T libtorrent::dht::dht_tracker::send_packet(...)
"""


def macos(*extra: str) -> str:
    names = ("/usr/lib/libSystem.B.dylib", "/usr/lib/libiconv.2.dylib", *extra)
    return "abi:\n" + "".join(
        f"\t{name} (compatibility version 1.0.0, current version 2.0.0)\n"
        for name in names
    )


def linux(*extra: str) -> str:
    return "Dynamic section at offset 0x99 contains entries:\n" + "".join(
        f" 0x0000000000000001 (NEEDED)             Shared library: [{name}]\n"
        for name in (*extra, "libgcc_s.so.1", "libc.so.6")
    )


class SessionPluginTests(unittest.TestCase):
    PARAMS = "libtorrent::v2::session_params::session_params("
    SESSION = "libtorrent::session::session("
    BRIDGE = (
        PARAMS + "libtorrent::settings_pack const&, std::__1::vector<"
        "std::__1::shared_ptr<libtorrent::v2::plugin>>)"
        "\n" + SESSION + "libtorrent::v2::session_params&&)"
        "\nlibtorrent::create_ut_metadata_plugin(libtorrent::torrent_handle const&, "
        "libtorrent::client_data_t)\n"
    )

    def test_explicit_session_plugins_are_accepted_with_both_archive_formats(self):
        check_session_plugins(self.BRIDGE)
        linux = (self.BRIDGE.replace("std::__1::", "std::")
                 + self.PARAMS + "libtorrent::v2::session_params&&)\n")
        check_session_plugins("session.cpp.o:\n" + "".join(
            "                 U " + symbol + "\n" for symbol in linux.splitlines()))

    def test_only_the_rust_verifier_can_link_apple_trust_functions(self):
        for symbol in ("_SecTrustEvaluateWithError", "_kSecClass", "  U _SecKeychainOpen"):
            with self.assertRaisesRegex(ValueError, "Security API"):
                check_session_plugins(self.BRIDGE + symbol + "\n")

    def test_smart_ban_and_implicit_defaults_are_rejected_even_alongside_valid_sessions(self):
        for call in (
            self.PARAMS + ")", self.PARAMS + "libtorrent::settings_pack&&)",
            self.SESSION + ")", self.SESSION + "libtorrent::settings_pack const&)",
            "libtorrent::read_session_params(libtorrent::bdecode_node const&, flags)",
            "libtorrent::create_smart_ban_plugin(libtorrent::torrent_handle const&, "
            "libtorrent::client_data_t)",
            "libtorrent::create_ut_pex_plugin(libtorrent::torrent_handle const&, "
            "libtorrent::client_data_t)",
        ):
            with self.subTest(call=call), self.assertRaisesRegex(ValueError, "plugin"):
                check_session_plugins(self.BRIDGE + "   U " + call + "\n")

    def test_missing_archive_imports_cannot_prove_explicit_session_configuration(self):
        for incomplete in ("", self.BRIDGE.replace(self.SESSION, "missing("),
                           self.BRIDGE.replace(self.PARAMS, "missing("),
                           self.SESSION + "libtorrent::v2::session_params&&)\n"
                           + self.PARAMS + "libtorrent::v2::session_params const&)\n"):
            with self.subTest(symbols=incomplete), self.assertRaisesRegex(ValueError, "plugin"):
                check_session_plugins(incomplete)


class LinkageTests(unittest.TestCase):
    def test_an_extra_implementation_cannot_hide_behind_a_matching_static_symbol_set(self):
        for platform, runtime, symbols in (
            ("darwin", macos(), MAC_SYMBOLS), ("linux", linux(), ELF_SYMBOLS),
        ):
            for duplicate in symbols.splitlines()[:2]:
                with self.subTest(platform=platform, symbol=duplicate), self.assertRaisesRegex(
                        ValueError, "duplicate"):
                    check_linkage(platform, runtime, symbols + duplicate + "\n")

    def test_every_managed_session_image_has_exactly_one_dht_sender(self):
        sender = "0000000000125500 T libtorrent::dht::dht_tracker::send_packet(...)\n"
        for image in (ELF_SYMBOLS + sender, ELF_SYMBOLS.replace(sender, "")):
            with self.assertRaisesRegex(ValueError, "DHT"):
                check_linkage("linux", linux(), image)
        check_linkage("linux", linux(), ELF_SYMBOLS + sender.replace(")", ") [clone .cold]"))
        session = "0000000000125020 t libtorrent::session::session()\n"
        check_linkage("linux", linux(), session + sender, peer=True)

    def test_managed_contract_requires_every_disk_and_control_symbol(self):
        for platform, libraries, symbols, prefix in (
            ("darwin", macos(), MAC_SYMBOLS, "_"), ("linux", linux(), ELF_SYMBOLS, "")
        ):
            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, symbols, managed=True)
            exports = [f"0000000001234567 T {prefix}ito_lt_torrent_{name}\n" for name in (
                "open", "load", "inspect_metainfo", "verify_piece", "scan_piece", "copy_piece", "close", "inspect", "select", "pause", "piece", "have",
                "poll", "complete", "post_stats", "paused", "reset", "recheck",
                "request_read", "poll_read", "cancel_read", "collect", "configure_transport",
                "inspect_transport", "open_trackers", "tracker_route", "inspect_route",
                "tracker_identity", "connect_peers", "discard_candidates")]
            image = symbols + "".join(exports)
            check_linkage(platform, libraries, image, managed=True)
            for export in exports:
                with self.assertRaises(ValueError):
                    check_linkage(platform, libraries, image.replace(export, ""), managed=True)

            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, image, managed_peer=True)
            ingress = [f"0000000001234567 T {prefix}ito_lt_torrent_{name}\n" for name in
                       ("open_loopback", "open_swarm", "swarm", "connected_peers", "set_upload",
                        "load_magnet", "start",
                        "capture", "restart_piece", "restart_ready")]
            peer = image + "".join(ingress)
            check_linkage(platform, libraries, peer, managed_peer=True)
            if platform == "darwin":
                chain = macos("/System/Library/Frameworks/Security.framework/Versions/A/Security")
                check_linkage(platform, chain, image, managed=True)
                with self.assertRaisesRegex(ValueError, "unexpected native dependencies"):
                    check_linkage(platform, macos("/tmp/Security"), image, managed=True)
                with self.assertRaisesRegex(ValueError, "unexpected native dependencies"):
                    check_linkage(platform, chain, peer, managed_peer=True)
                with self.assertRaisesRegex(ValueError, "unexpected native dependencies"):
                    check_linkage(platform, chain, symbols)
                with self.assertRaisesRegex(ValueError, "unexpected native dependencies"):
                    check_linkage(platform, chain, peer, benchmark=True)
                capacity = peer + APPLE_VERIFY + APPLE_IMPORTS

                def audit(binary, deps=chain, bindings=APPLE_BINDINGS):
                    check_linkage(platform, deps, binary, profile_benchmark=True, bindings=bindings)

                audit(capacity)
                for invalid in (peer, peer + APPLE_VERIFY, peer + APPLE_IMPORTS,
                                capacity + APPLE_VERIFY,
                                capacity + "                 U _SecItemCopyMatching\n",
                                capacity + "                 U _SecKeychainOpen\n",
                                capacity + "                 U _kSecClass\n",
                                capacity + "                 U _SecTrustSetPolicies\n",
                                capacity.replace("_SecTrustEvaluateWithError", "_Other"),
                                capacity.replace("torrent_capture", ""),
                                capacity.replace("torrent_discard_candidates", ""),
                                capacity.replace("torrent_inspect_metainfo", ""),
                                capacity.replace("torrent_open_swarm", "")):
                    with self.assertRaises(ValueError):
                        audit(invalid)
                for bad in (macos("/tmp/Security"), macos()):
                    with self.assertRaises(ValueError):
                        audit(capacity, deps=bad)
                for bad in ("", APPLE_BINDINGS.replace("(from Security)", "(from libSystem)", 1),
                            APPLE_BINDINGS + "  (undefined) external _Other (from Security)\n"):
                    with self.assertRaises(ValueError):
                        audit(capacity, bindings=bad)
            check_linkage(platform, libraries, peer, benchmark=True)
            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, image, benchmark=True)
            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, peer.replace("torrent_poll", ""), benchmark=True)
            for export in ingress:
                with self.assertRaises(ValueError):
                    check_linkage(platform, libraries, peer.replace(export, ""), managed_peer=True)

    def test_offline_controls_need_the_piece_path_instead_of_a_swarm_constructor(self):
        for platform, libraries, symbols, prefix in (
            ("darwin", macos(), MAC_SYMBOLS, "_"), ("linux", linux(), ELF_SYMBOLS, "")
        ):
            methods = ("open", "load", "inspect_metainfo", "piece", "select", "pause", "paused", "inspect",
                       "poll", "complete", "reset", "recheck", "close")
            exports = [f"0000000001234567 T {prefix}ito_lt_torrent_{method}\n" for method in methods]
            image = symbols + "".join(exports)
            check_linkage(platform, libraries, image, offline_benchmark=True)
            for export in exports:
                with self.subTest(symbol=export), self.assertRaises(ValueError):
                    check_linkage(platform, libraries, image.replace(export, ""),
                                  offline_benchmark=True)
            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, image, benchmark=True)
            with self.assertRaisesRegex(ValueError, "ambiguous"):
                check_linkage(platform, libraries, image, offline_benchmark=True, benchmark=True)

    def test_macos_accepts_the_two_frameworks_required_by_the_ip_notifier(self):
        names = macos(
            "/usr/lib/libc++.1.dylib",
            "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation",
            "/System/Library/Frameworks/SystemConfiguration.framework/Versions/A/SystemConfiguration",
        )
        self.assertEqual(len(check_linkage("darwin", names, MAC_SYMBOLS)), 5)

    def test_macos_rejects_unexpected_libraries_even_with_a_familiar_name(self):
        for name in (
            "@rpath/libtorrent-rasterbar.dylib",
            "/opt/homebrew/lib/libssl.3.dylib",
            "@executable_path/libc++.1.dylib",
            "/usr/lib/libcurl.4.dylib",
            "/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit",
        ):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "unexpected"):
                check_linkage("darwin", macos(name), MAC_SYMBOLS)

    def test_linux_accepts_the_rust_and_cpp_runtime_libraries(self):
        dependencies = check_linkage("linux", linux("libstdc++.so.6", "libm.so.6"), ELF_SYMBOLS)
        self.assertEqual(dependencies, {"libgcc_s.so.1", "libc.so.6", "libstdc++.so.6", "libm.so.6"})

    def test_only_the_matching_system_interpreter_can_also_be_a_needed_library(self):
        for path in ("/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-aarch64.so.1"):
            loader = path.rsplit("/", 1)[1]
            header = f"      [Requesting program interpreter: {path}]\n"
            with self.subTest(path=path):
                names = check_linkage("linux", header + linux(loader), ELF_SYMBOLS)
                self.assertIn(loader, names)
                self.assertNotIn(loader, check_linkage("linux", header + linux(), ELF_SYMBOLS))
                check_linkage("linux", header + linux("libasan.so.8", loader),
                              ELF_SYMBOLS, "address")
                with self.assertRaisesRegex(ValueError, "ASan must be the first"):
                    check_linkage("linux", header + linux(loader, "libasan.so.8"),
                                  ELF_SYMBOLS, "address")

    def test_a_loader_name_cannot_authorize_an_unrelated_needed_library(self):
        name = "ld-linux-x86-64.so.2"
        header = f"      [Requesting program interpreter: /lib64/{name}]\n"
        for output in (
            linux(name), header + linux("/opt/" + name),
            header + linux("ld-linux-aarch64.so.1"),
            header + linux(name, "libssl.so.3"),
            header.replace("/lib64/", "/opt/") + linux(name),
            header + header + linux(name),
        ):
            with self.subTest(output=output), self.assertRaises(ValueError):
                check_linkage("linux", output, ELF_SYMBOLS)

    def test_linux_fails_closed_on_a_new_direct_dependency(self):
        for name in (
            "libtorrent-rasterbar.so.2.0", "libboost_system.so.1.83.0",
            "libcrypto.so.3", "libgnutls.so.30", "libgcrypt.so.20", "/opt/local/libc.so.6",
        ):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "unexpected"):
                check_linkage("linux", linux(name), ELF_SYMBOLS)

    def test_a_late_address_runtime_is_present_but_cannot_instrument_the_process(self):
        with self.assertRaisesRegex(ValueError, "ASan must be the first"):
            check_linkage("linux", linux("libm.so.6", "libasan.so.8"), ELF_SYMBOLS, "address")

    def test_only_the_requested_sanitizer_runtime_may_be_present(self):
        for mode, library, marker in (
            ("address", "libasan.so.8", "__asan_init"),
            ("undefined", "libubsan.so.1", "__ubsan_handle_type_mismatch_v1"),
        ):
            with self.subTest(mode=mode):
                self.assertIn(library, check_linkage("linux", linux(library), ELF_SYMBOLS, mode))
                embedded = ELF_SYMBOLS + f"0000000000125100 T {marker}\n"
                check_linkage("linux", linux(), embedded, mode)
                with self.assertRaisesRegex(ValueError, "missing Linux sanitizer"):
                    check_linkage("linux", linux(), ELF_SYMBOLS, mode)
                with self.assertRaisesRegex(ValueError, "unexpected sanitizer"):
                    check_linkage("linux", linux(library), ELF_SYMBOLS)
                with self.assertRaisesRegex(ValueError, "unexpected sanitizer"):
                    check_linkage("linux", linux(), embedded)

        with self.assertRaisesRegex(ValueError, "unexpected sanitizer"):
            check_linkage("linux", linux("libasan.so.8", "libubsan.so.1"), ELF_SYMBOLS, "address")

    def test_stripped_missing_imported_or_similar_symbols_cannot_prove_static_linkage(self):
        for symbols in (
            "",
            ELF_SYMBOLS.replace("ito_lt_abi_version", "test_ito_lt_abi_version"),
            ELF_SYMBOLS.replace("libtorrent::version()", "libtorrent::version_str"),
            ELF_SYMBOLS.replace("0000000000125010 T", "                 U"),
            ELF_SYMBOLS.replace("0000000000125000 t", "0000000000125000 D"),
            MAC_SYMBOLS,
        ):
            with self.subTest(symbols=symbols), self.assertRaisesRegex(ValueError, "missing static"):
                check_linkage("linux", linux(), symbols)

    def test_a_version_stub_cannot_substitute_for_any_part_of_session_delivery(self):
        for platform, runtime, symbols in (
            ("darwin", macos(), MAC_SYMBOLS), ("linux", linux(), ELF_SYMBOLS),
        ):
            for name in ("session::session(", "session_open", "session_post_stats",
                         "session_poll", "session_close"):
                with self.subTest(platform=platform, name=name), self.assertRaisesRegex(
                        ValueError, "missing static session"):
                    check_linkage(platform, runtime, symbols.replace(name, "absent"))

    def test_each_peer_requires_a_static_session_without_the_bridge(self):
        symbol = "0000000000125000 t libtorrent::session::session()"
        for platform, runtime, bridge in (
            ("darwin", macos(), MAC_SYMBOLS), ("linux", linux(), ELF_SYMBOLS),
        ):
            check_linkage(platform, runtime, symbol, peer=True)
            for invalid in ("", symbol.replace(" t ", " U "), symbol + "\n" + bridge):
                with self.subTest(symbol=invalid), self.assertRaisesRegex(ValueError, "session"):
                    check_linkage(platform, runtime, invalid, peer=True)
            with self.assertRaisesRegex(ValueError, "missing static"):
                check_linkage(platform, runtime, symbol)

    def test_unrecognized_dependency_output_cannot_skip_the_allowlist(self):
        for platform, output in (
            ("darwin", ""), ("darwin", "abi:\n"),
            ("darwin", macos() + "\tinvalid\n"),
            ("linux", ""), ("linux", linux() + " (NEEDED) invalid\n"),
            ("win32", ""),
        ):
            with self.subTest(platform=platform, output=output), self.assertRaises(ValueError):
                check_linkage(platform, output, ELF_SYMBOLS)


class WindowsLinkageTests(unittest.TestCase):
    @staticmethod
    def imports(*extra):
        names = ["KERNEL32.dll", "msvcp140.dll", "VCRUNTIME140.dll", "vcruntime140_1.dll",
                 "api-ms-win-crt-runtime-l1-1-0.dll", "api-ms-win-crt-heap-l1-1-0.dll", *extra]
        return ("File Type: EXECUTABLE IMAGE\n\n  Section contains the following imports:\n"
                + "".join(f"\n    {dll}\n         140501200 Import Address Table\n"
                          "         140501300 Import Name Table\n" for dll in names)
                + "\n  Summary\n")

    @staticmethod
    def symbols():
        entries = [
            ("ito_lt_abi_version", "ito_lt:abi"),
            ("?version@libtorrent@@YAPEBDXZ", "torrent-rasterbar:version"),
            ("??0session@libtorrent@@QEAA@AEBUsession_params@1@@Z", "torrent-rasterbar:session"),
            ("?send_packet@dht_tracker@dht@libtorrent@@QEAAHXZ", "torrent-rasterbar:ito_dht_tracker"),
            *((f"ito_lt_session_{op}", "ito_lt:session") for op in ("open", "poll", "close", "post_stats")),
        ]
        return (" abi\n\n Timestamp is abcdef (date)\n\n Preferred load address is 0000000140000000\n"
                "  Address         Publics by Value              Rva+Base               Lib:Object\n"
                + "".join(f" 0001:{i:08x}       {symbol} 0000000140001{i:03x} f   {owner}.cpp.obj\n"
                          for i, (symbol, owner) in enumerate(entries)))

    def setUp(self):
        from pe import Image

        self.image = Image("abi", 0xabcdef, 0x140000000, {1: (0x1000, 16)})

    def check(self, symbols, **kwargs):
        return check_linkage("win32", self.imports(), symbols, image=self.image, **kwargs)

    def test_only_an_audited_cmake_library_or_the_exact_cargo_archive_can_own_the_code(self):
        symbols = self.symbols()
        names = self.check(symbols)
        self.assertIn("vcruntime140_1.dll", names)
        bundle = Path("libito_lt_sys-1234567812345678.rlib")
        rust = symbols.replace("ito_lt:", bundle.stem + ":").replace(
            "torrent-rasterbar:", bundle.stem + ":")
        self.check(rust, bridge_bundle=bundle)
        for changed in (rust.replace("12345678", "deadbeef"), symbols,
                        rust.replace("session.cpp.obj", "session2.cpp.obj")):
            with self.subTest(changed=changed), self.assertRaisesRegex(ValueError, "owner"):
                self.check(changed, bridge_bundle=bundle)
        for changed in (symbols.replace("ito_lt:abi", "foreign:abi"),
                        symbols.replace("torrent-rasterbar:version", "ito_lt:version"),
                        symbols.replace(":ito_dht_tracker", ":dht_tracker")):
            with self.assertRaisesRegex(ValueError, "owner"):
                self.check(changed)

    def test_only_the_cargo_benchmark_may_use_managed_root_imports_in_a_transfer_pair(self):
        bundle = Path("libito_lt_sys-1234567812345678.rlib")
        imports = self.imports("SHELL32.dll", "combase.dll")
        methods = ("open_swarm", "load_magnet", "start", "inspect", "poll", "complete", "close")
        symbols = self.symbols()
        for offset, method in enumerate(methods, 8):
            owner = "io_api" if method in ("poll", "complete") else "api"
            symbols += (f" 0001:{offset:08x}       ito_lt_torrent_{method} "
                        f"0000000140001{offset:03x} f   ito_lt:{owner}.cpp.obj\n")
        rust = symbols.replace("ito_lt:", bundle.stem + ":").replace("torrent-rasterbar:", bundle.stem + ":")
        names = check_linkage("win32", imports, rust, image=self.image, benchmark=True, bridge_bundle=bundle)
        self.assertIn("shell32.dll", names)
        with self.assertRaisesRegex(ValueError, "owner"):
            check_linkage("win32", imports, symbols, image=self.image, benchmark=True, bridge_bundle=bundle)
        with self.assertRaises(ValueError):
            check_linkage("win32", imports, symbols, image=self.image, benchmark=True)
        peer = "\n".join(line for line in symbols.splitlines() if "ito_lt:" not in line)
        with self.assertRaisesRegex(ValueError, "unexpected native dependencies"):
            check_linkage("win32", imports, peer, image=self.image, peer=True)

    def test_each_torrent_entry_requires_its_own_implementation_object(self):
        tracker = " 0001:00000008       ito_lt_tracker_peer_allowed 0000000140001008 f   ito_lt:api.cpp.obj\n"
        self.check(self.symbols() + tracker)
        with self.assertRaisesRegex(ValueError, "owner"):
            self.check(self.symbols() + tracker.replace(":api.", ":abi."))
        for operation, owner in (("open", "api"), ("discard_candidates", "api"),
                                 ("poll_read", "io_api"), ("poll_pex", "pex_api"),
                                 ("inspect_metainfo", "metainfo"), ("verify_piece", "metainfo"),
                                 ("scan_piece", "metainfo"), ("copy_piece", "metainfo")):
            entry = (" 0001:00000008       ito_lt_torrent_" + operation
                     + " 0000000140001008 f   ito_lt:" + owner + ".cpp.obj\n")
            self.check(self.symbols() + entry)
            for wrong in {"api", "io_api", "pex_api", "metainfo"} - {owner}:
                with self.subTest(operation=operation, wrong=wrong), self.assertRaisesRegex(ValueError, "owner"):
                    self.check(self.symbols() + entry.replace(":" + owner, ":" + wrong))

    def test_every_declared_bridge_entry_has_one_definition_in_its_audited_object(self):
        from pe import definition
        from sources import BRIDGE, ROOT

        # A moved definition must break the audit even on hosts without MSVC.
        # Keep the expected owners independent of the sources being checked.
        bridge = ROOT / BRIDGE
        signature = r"uint32_t (ito_lt_\w+)\("
        declared = [name for header in (bridge / "include").glob("*.h")
                    for name in re.findall("^" + signature, header.read_text(encoding="utf-8"), re.M)]
        actual = [(name, source.stem) for source in (bridge / "cpp").rglob("*.cpp")
                  for name in re.findall('^extern "C" ' + signature, source.read_text(encoding="utf-8"), re.M)]
        self.assertTrue(declared)
        self.assertEqual(len(set(declared)), len(declared))
        self.assertCountEqual(declared, [name for name, _ in actual])
        for name, owner in actual:
            with self.subTest(name=name):
                self.assertEqual(definition(name), (name, owner, "ito_lt"))

    def test_stale_maps_data_imports_and_duplicate_or_missing_functions_do_not_pass(self):
        symbols = self.symbols()
        for change in (symbols.replace(" abcdef ", " deadbeef "), symbols.replace(" abi\n", " wrong\n"),
                       symbols.replace(" 0001:", " 0002:"), symbols.replace("0000000140001000", "0000000140001100"),
                       symbols.replace(" f   ", "     "), symbols.replace("ito_lt_abi_version", "__imp_ito_lt_abi_version"),
                       symbols.replace("YAPEBDXZ", "YAHXZ"), symbols.replace("send_packet@", "send_packet2@"),
                       symbols.replace("ito_lt_session_open", "missing"), symbols + symbols.splitlines()[-8] + "\n"):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check(change)
        peer = "\n".join(line for line in symbols.splitlines() if "ito_lt:" not in line)
        self.check(peer, peer=True)
        with self.assertRaises(ValueError):
            self.check(symbols, peer=True)

    def test_import_descriptors_are_checked_even_when_paths_or_extensions_look_familiar(self):
        from pe import ASAN, libraries

        self.assertIn(ASAN, libraries(self.imports(ASAN), "address"))
        self.assertIn("dbghelp.dll", libraries(self.imports(ASAN, "DBGHELP.dll"), "address"))
        folders = self.imports("shell32.dll", "combase.dll")
        self.assertIn("shell32.dll", libraries(folders, "", managed=True))
        with self.assertRaises(ValueError):
            libraries(folders, "")
        for invalid in ("not-a-dll", r"C:\temp\kernel32.dll", "libtorrent.dll", "libcrypto.dll", "dbghelp.dll",
                        "ucrtbased.dll", "VCRUNTIME140D.dll", "MSVCP140D.dll", "libstdc++-6.dll",
                        "api-ms-win-crt-.dll", "api-ms-win-crt-fake-l1-1-0.dll", ASAN):
            with self.subTest(dll=invalid), self.assertRaises(ValueError):
                libraries(self.imports(invalid), "")
        for mode in ("address", "undefined"):
            with self.assertRaises(ValueError):
                libraries(self.imports(), mode)
        for malformed in (self.imports().replace("  Summary", ""), self.imports() + "    other.dll",
                          self.imports().replace("    KERNEL32.dll", ""), self.imports() + "delay load imports"):
            with self.assertRaises(ValueError):
                libraries(malformed, "")

    def test_a_cargo_example_uses_only_the_matching_map_and_x64_executable_sections(self):
        from pe import image, link_map

        # DOS header, x64 COFF header, PE32+ optional header and one code section.
        content = bytearray(64 + 24 + 112 + 40)
        struct.pack_into("<2s58xI", content, 0, b"MZ", 64)
        struct.pack_into("<4sHHI8xH", content, 64, b"PE\0\0", 0x8664, 1, 0xabcdef, 112)
        struct.pack_into("<H22xQ", content, 88, 0x20b, 0x140000000)
        struct.pack_into("<8xII20xI", content, 200, 16, 0x1000, 0x20000000)
        with tempfile.TemporaryDirectory() as root:
            binary = Path(root) / "abi.exe"
            binary.write_bytes(content)
            self.assertEqual(image(binary), self.image)
            copy = binary.with_name("abi-other.exe")
            copy.write_bytes(content)
            copy.with_suffix(".map").write_text(self.symbols(), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "missing"):
                link_map(binary)
            binary.with_suffix(".map").write_text(self.symbols(), encoding="utf-8")
            target, symbols = link_map(binary)
            check_linkage("win32", self.imports(), symbols, image=target)
            for invalid in (content[:-1], content[:68] + b"\x4c\x01" + content[70:],
                            content[:236] + bytes(4)):
                copy.write_bytes(invalid)
                with self.assertRaises(ValueError):
                    image(copy)

    def test_only_bridge_undefined_symbols_determine_the_plugin_configuration(self):
        from coff import imports

        prefix = "009 00000000 UNDEF  notype ()    External     | "
        abi = "00A 00000000 SECT3  notype ()    External     | ito_lt_abi_version"
        params = ("??0session_params@v2@libtorrent@@Q (public: __cdecl libtorrent::v2::session_params::"
                  "session_params(class std::vector<class std::shared_ptr<struct libtorrent::v2::plugin> >))")
        session = ("??0session@libtorrent@@Q (public: __cdecl libtorrent::session::session("
                   "struct libtorrent::v2::session_params &&))")
        smart = ("?create_smart_ban_plugin@libtorrent@@Y "
                 "(class std::shared_ptr<class libtorrent::plugin> __cdecl libtorrent::create_smart_ban_plugin(void))")
        valid = [abi, prefix + params, prefix + session]
        check_session_plugins(imports(valid + [prefix.replace("UNDEF", "SECT3") + smart]))
        for altered in (valid + [prefix + smart], valid + [abi], valid[1:], valid[:-1],
                        valid + [prefix + "??0session@libtorrent@@Q"]):
            with self.assertRaises(ValueError):
                check_session_plugins(imports(altered))


if __name__ == "__main__":
    unittest.main(verbosity=2)
