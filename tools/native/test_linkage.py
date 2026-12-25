"""Check both linkage policies without installing a cross compiler or libtorrent."""

import unittest

from linkage import check_linkage, check_session_plugins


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
                "open", "load", "close", "inspect", "select", "pause", "piece", "have",
                "poll", "complete", "post_stats", "paused", "reset", "recheck",
                "request_read", "poll_read", "cancel_read", "collect", "configure_transport",
                "inspect_transport", "open_trackers", "tracker_route", "inspect_route",
                "tracker_identity", "connect_peers")]
            image = symbols + "".join(exports)
            check_linkage(platform, libraries, image, managed=True)
            for export in exports:
                with self.assertRaises(ValueError):
                    check_linkage(platform, libraries, image.replace(export, ""), managed=True)

            with self.assertRaises(ValueError):
                check_linkage(platform, libraries, image, managed_peer=True)
            ingress = [f"0000000001234567 T {prefix}ito_lt_torrent_{name}\n" for name in
                       ("open_loopback", "open_swarm", "swarm", "set_upload",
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
            methods = ("open", "load", "piece", "select", "pause", "paused", "inspect",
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


if __name__ == "__main__":
    unittest.main(verbosity=2)
