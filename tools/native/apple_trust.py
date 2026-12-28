"""Only the Rust platform verifier needs Security in the managed capacity image."""

from collections import Counter
import re


FRAMEWORK = "/System/Library/Frameworks/Security.framework/Versions/A/Security"
VERIFIER = ("<rustls_platform_verifier::verification::apple::Verifier as "
            "rustls::verify::ServerCertVerifier>::verify_server_cert")
# The pinned rustls-platform-verifier and security-framework archives
# account for all ten imports. A change requires a new provenance check.
TRUST = Counter({
    "_SecCertificateCopySubjectSummary", "_SecCertificateCreateWithData",
    "_SecCopyErrorMessageString", "_SecPolicyCreateSSL", "_SecTrustCreateWithCertificates",
    "_SecTrustEvaluateWithError", "_SecTrustSetAnchorCertificates",
    "_SecTrustSetAnchorCertificatesOnly", "_SecTrustSetOCSPResponse", "_SecTrustSetVerifyDate",
})


def check(libraries: set[str], functions: Counter, symbols: str, bindings: str) -> None:
    """Cross-check the linked functions and their providers in the same Mach-O."""
    if FRAMEWORK not in libraries or functions[VERIFIER] != 1:
        raise ValueError("missing or ambiguous Apple platform verifier")
    imports = Counter(re.findall(r"\bU\s+(_k?Sec\S+)", symbols))
    providers = Counter(re.findall(r"(\S+) \(from Security\)$", bindings, re.MULTILINE))
    if imports != TRUST or providers != TRUST:
        raise ValueError("unexpected Security API in profile capacity image")
