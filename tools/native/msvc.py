"""Read Ninja's cl.exe invocations without treating Windows backslashes as shell escapes."""

from pathlib import Path, PureWindowsPath
import re

import asio_source
from sources import require


CPP_SUFFIXES = (".cc", ".cxx", ".cpp")


def arguments(command: str) -> list[str]:
    """Tokenize the MSVC quotes and backslashes CMake uses, including /I"path with spaces"."""
    require(not any(c in command for c in "\r\n\0"), "invalid native compiler command")
    args = []
    word = []
    quoted = False
    for token in re.findall(r'\\*"|[ \t]+|[^ \t"\\]+|\\+', command):
        if token.endswith('"'):
            slashes = len(token) - 1
            word.append("\\" * (slashes // 2))
            if slashes % 2:
                word.append('"')
            else:
                quoted = not quoted
        elif quoted or not token.isspace():
            word.append(token)
        elif word:
            args.append("".join(word))
            word.clear()
    if word:
        args.append("".join(word))
    require(not quoted and args and PureWindowsPath(args[0]).name.lower() in {"cl", "cl.exe"},
            "expected an MSVC compiler command")
    return args[1:]


def flags(command: str) -> list[str]:
    """Normalize joined and separated switches. MSVC distinguishes /FI from /Fi."""
    overrides = ("-FI", "-Yc", "-Yu", "-X", "-link", "-external:env:", "-imacros",
                 "-include", "-iquote", "-experimental:module", "-headerUnit", "-ifcSearchDir",
                 "-reference", "-Tc", "-Tp")
    result = []
    args = iter(arguments(command))
    for arg in args:
        require(arg and not arg.startswith("@"), "unexpected MSVC response file")
        if arg.startswith(("-", "/")):
            arg = "-" + arg[1:]
        if arg in ("-D", "-U", "-I", "-external:I", "-Fo"):
            value = next(args, "")
            require(value and not value.startswith(("@", "-", "/")), "missing MSVC switch value")
            arg += value
        require(arg != "-u" and not arg.startswith(overrides), "unexpected MSVC input override")
        result.append(arg)
    return result


def resolve(directory: Path, name: str) -> Path:
    return (directory / name.replace("\\", "/")).resolve()


def includes(options: list[str], directory: Path) -> list[Path]:
    return [resolve(directory, arg[len(prefix):]) for arg in options
            for prefix in ("-I", "-external:I") if arg.startswith(prefix)]


def check_asio(options: list[str], search: list[Path], build: Path, boost: Path, *, cpp: bool) -> None:
    """Only the single checked socket implementation may precede pinned Boost."""
    roots = [build / asio_source.OVERLAY, boost]
    require((not cpp or [path for path in search if path in roots] == roots)
            and not any((path / "boost").exists() for path in search if path not in roots),
            "missing, shadowed or reordered Boost socket headers")
    overrides = {"-DBOOST_ASIO_DISABLE_IOCP", "-DBOOST_ASIO_SEPARATE_COMPILATION",
                 "-DBOOST_ASIO_DYN_LINK", "-DBOOST_ASIO_DETAIL_SOCKET_OPS_IPP",
                 "-DWSASocketW", "-DWSA_FLAG_NO_HANDLE_INHERIT"}
    require(not overrides.intersection(arg.split("=", 1)[0] for arg in options),
            "overridden Asio socket implementation")


def output(entry: dict, source: Path, build: Path) -> Path:
    """Bind the recorded translation unit and object name to the command actually audited."""
    directory = Path(entry["directory"]).resolve()
    options = flags(entry["command"])
    objects = [resolve(directory, option[3:]) for option in options if option.startswith("-Fo")]
    inputs = [resolve(directory, option) for option in options
              if not option.startswith("-") and option.lower().endswith((".c", *CPP_SUFFIXES))]
    require(inputs == [source] and "-c" in options, "wrong MSVC translation unit")
    require(directory.is_relative_to(build) and len(objects) == 1
            and objects[0].is_relative_to(build) and objects[0].suffix.lower() == ".obj",
            "expected one MSVC object in the selected build")
    if entry.get("output"):
        require(resolve(directory, entry["output"]) == objects[0], "inconsistent MSVC output")
    return objects[0]


def check_options(options: list[str], sanitizer: str, *, cpp: bool, owned: bool) -> None:
    """Match the DLL CRT used by Rust even for a debug Cargo profile."""
    require(("-TC" if cpp else "-TP") not in options, "MSVC language overrides the source type")
    runtime = [arg for arg in options if arg.startswith(("-MD", "-MT", "-ML"))]
    crt = ("-D_DEBUG", "-D_MT", "-D_DLL", "-D_ITERATOR_DEBUG_LEVEL")
    require(runtime == ["-MD"] and not any(arg.startswith(crt) for arg in options),
            "incorrect MSVC CRT")
    sdk = {"-D_WIN32_WINNT=0x0A00", "-DWINVER=0x0A00", "-DNOMINMAX"}
    require(sdk.issubset(options) and not any(arg.startswith("-U") for arg in options),
            "incorrect Windows target definitions")
    names = [arg[2:].split("=", 1)[0] for arg in options if arg.startswith("-D")]
    require(len(names) == len(set(names)), "overridden MSVC definitions")
    require("-Z7" in options and not any(arg.startswith(("-Zi", "-ZI", "-GL")) for arg in options),
            "MSVC objects must be self-contained")
    warnings = [arg for arg in options if arg.startswith("-WX")]
    require(warnings == (["-WX"] if owned else []), "warnings-as-errors must be scoped to Ito targets")
    if owned:
        required = {"-W4", "-utf-8", "-bigobj"}
        if cpp:
            required.update(("-permissive-", "-Zc:__cplusplus"))
        levels = [arg for arg in options if re.fullmatch(r"-W[0-4]", arg)]
        require(required.issubset(options) and levels[-1:] == ["-W4"]
                and not any(arg.startswith(("-w", "-Zc:__cplusplus-", "-source-charset:",
                                            "-execution-charset:")) or arg == "-permissive"
                            for arg in options), "Ito warnings or compiler settings disabled")
    if cpp:
        require({arg for arg in options if arg.startswith("-EH")} == {"-EHsc"}
                and {arg for arg in options if arg.startswith("-std:")} == {"-std:c++17"},
                "incorrect MSVC C++ options")
    instrumentation = [arg for arg in options if arg.startswith(("-fsanitize", "-fno-sanitize"))]
    require(sanitizer in ("", "address")
            and instrumentation == (["-fsanitize=address"] if sanitizer else []),
            "incorrect native sanitizer instrumentation")
