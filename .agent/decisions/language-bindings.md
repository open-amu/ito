# Generate calls on the managed objects

The [profile](../../crates/ito-profile/src/lib.rs) already owns authorization,
admission, retries and shutdown. Use optional attributes on its actual methods.
Keep linkage in [ito-ffi](../../adapters/ito-ffi/src/lib.rs) and language
conversion support in [ito-uniffi](../../adapters/ito-uniffi/src/lib.rs).
Neither package opens a store, dispatches a request or retains a second handle
table. The checked dependency graph prevents reaching around the profile.

Pin Mozilla UniFFI 0.33.0 (MPL-2.0) for the macros and the generator.
It is maintained upstream and still pre-1.0. Its runtime and generated code
can change together. Keep them on one exact version and generate both languages
from the same compiled library in a fresh directory. Keep the CLI out of
linked applications. No external crate enters a core layer.

Use checked conversions for constrained numbers, identifiers, masks, limits
and goals. Preserve an unrepresentable native path as absent. Substitution of
a similar-looking path could redirect an operation. Keep adapter errors private
and deliver the managed category and next action. Provider injection remains
a Rust concern. Route sharing changes through the same task edit as
other settings. The input may contain a credential. Do not echo the
original edit in a status or error. Keep the two live detail pages in
Rust until the receiving host defines handling of sensitive peer data.

A second facade would have to repeat every policy and lifetime change.
Hand-written Kotlin and Swift marshalling would need two more implementations
of each representation. A generator does not make arbitrary borrowed buffers
portable. Keep methods with incompatible signatures in Rust. For example,
the generated Swift protocol for an in-place read took a value while the
implementation required an inout buffer. Reconsider that boundary with
the SDK, after both compilers and an interrupted read agree on ownership.

See the [map](../map/bindings.md) and [build results](../evidence/bindings.md).
