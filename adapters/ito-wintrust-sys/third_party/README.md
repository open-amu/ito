# Windows verifier sources

The two source files below `rustls-platform-verifier/` are the unmodified
[verification module](https://github.com/rustls/rustls-platform-verifier/tree/252e25161a91af476cbea620e29d277592d27ec7/rustls-platform-verifier/src/verification)
files `mod.rs` and `windows.rs` from the 0.7.1 crates.io archive.
Archive SHA-256 is `1167586491e2b18b8bfbb293e8180ec17c201c4f076d7cb3070ca964e7598f98`.
Both upstream licenses are included, [Apache-2.0](rustls-platform-verifier/LICENSE-APACHE)
or [MIT](rustls-platform-verifier/LICENSE-MIT).

Keep these inputs and the workspace pin together. [build.rs](../build.rs) checks
both files before generating the proxy-only variant in Cargo's output directory.
It also checks the final digest and rejects missing or repeated edits. Review
the Windows policy, OCSP handling and all chain calls before updating the hashes.
Remove the copy once the upstream API enforces both retrieval restrictions with
system trust and passes the same tests.
