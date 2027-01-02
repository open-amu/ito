# Generated bindings and mobile engine probes

2027-01-01, macOS arm64, focused debug checks during development
of `9e93cbd2` and `1248a60e`. These checks cover the [managed bindings](../map/bindings.md),
not an SDK, a published archive or a physical phone.

## Compile the generated languages

Set `KOTLINC` to the compiler, `JAVA_HOME` to its runtime and `JNA` to the
5.18.1 jar. Run `./tools/check.sh bindings` after preparing locked native
sources. [The command](../../tools/native/bindings.py) checks the jar digest,
tests the checked conversions, generates from the compiled library in a new
directory and checks all 19 method names in each language before compiling.

UniFFI 0.33.0, Swift 6.4.4, Kotlin 2.4 and JBR 25. Seven Rust conversion
tests passed. The first compiled Swift object was 636,864 bytes and the Kotlin
jar 279,367 bytes. Kotlin emitted five redundant nullable marker warnings.
A non-Unicode native path crosses as absent, never a substituted path.
No generated source was edited. Borrowed playback buffers did not pass the
Swift protocol check in the initial fixture. See [scope](../decisions/language-bindings.md).

The [task edits](../../crates/ito-profile/src/bindings/task.rs) on
`94319db2` with local changes replaced the separate policy setter with
`configureTask`. The first conversion build failed on missing limits,
root lists and tracker ordinals. Nine conversion tests passed, including
rejection of duplicate roots, an empty output, oversized rates and zero
slots. Both compilers still checked 19 methods. The Swift object measured
719,648 bytes and the Kotlin jar 327,036 bytes with six redundant nullable
markers. On 2027-01-01 local build `0baeb9d6` repeated the checks after
root integration. Swift measured 719,648 bytes and Kotlin 327,042 bytes.
The iOS simulator also passed shutdown, forced exit and two reopens.
The generated input can hold a sensitive address. Never log it.

The [network receipt](../../crates/ito-profile/src/bindings/network.rs)
on the 2027-01-01 local build based on `2034f30d` carries the request
and any handle reduction. The audit first expected the removed getter.
Both languages now check `networkPolicy` among 19 methods. Ten Rust
tests passed. Swift measured 724,288 bytes and Kotlin 327,783 bytes with
six redundant nullable markers. All eleven simulator phases passed.

## Cross builds

With the standard libraries installed, run `./tools/check.sh mobile TARGET`
for each target. Android uses `ANDROID_NDK_HOME` for r27c, API 24. Apple
uses the Xcode SDK. CI checks the [platform and exported symbols](../../tools/native/mobile.py).

| Target | Observation |
|---|---|
| `aarch64-linux-android` | The first link included libc and had 4 KiB load segments. Searching the API directory first and linking for 16 KiB pages gave four 16 KiB segments and dynamic system libc, libm and libdl |
| `aarch64-apple-ios` | SDK 27.3 rejected the original libc++ minimum. Built for iOS 15.0, device platform |
| `aarch64-apple-ios-sim` | Separate arm64 simulator library, minimum 15.0. Linking the executable needed SystemConfiguration in addition to Security and libc++ |

Add `--exercise` only for the iOS simulator. The [Swift probe](../../tools/native/mobile_ios.swift)
created a profile, added a paused task, shut down cleanly, reopened, resumed and
was terminated with a checkpoint and an active writer. The [runner](../../tools/native/mobile_ios.py)
moved its own payload aside, terminated the app after removal, restored the
file and reopened twice. Both runs refused to certify shutdown. One original
binding and claim remained, with no exit record. Only the intent advanced
from version 2 to 3. This does not model background suspension.

On 2027-01-01 the [secondary-root probe](../../tools/native/mobile_choices.swift)
was added to local build `f985559a`. Its first test found shutdown
instead of the fifth launch and no second Swift input. The first real
recheck failed on a missing path. Swift lifts an optional PathBuf as
`String??`. A ternary returned a present inner nil. Check outer absence
separately. All eleven simulator phases passed on macOS arm64.

The new profile selects only the second file on the extra root. Two
forced reopens before dispatch, including one with reversed defaults,
retain the path, control version and claim with no binding. After a
running checkpoint the runner kills the process and moves the file
aside. A new recheck and two more reopens retain one pending request,
binding and generation. The [observer tests](../../tools/native/test_mobile_ios.py)
reject 25 inconsistent states in the new phases. The payload is synthetic,
with no peer or external traffic. This exercises interrupted control
and custody. It does not time a live scan or qualify device storage.

In a separate Android TV API 36 arm64 experiment, a disposable instrumentation
app without permissions loaded a single engine, checked the UniFFI ABI and
method checksums and called `info`. The initial ready check failed. On a fresh
emulator creation and two opens in separate processes returned
`Storage(VerifyFiles)`, no handle and an empty output directory. A database
was created. Locks excluded another opener and were available again.
An independent ext4 UUID query in the same private directory returned
`EACCES`, as did opening the filesystem root and the data ancestor. This
was an adjacent observation, not tracing the engine. No Android download or
shutdown was established. The disposable app is not part of this repository.

## Storage boundary

[SQLite tests](../../adapters/ito-sqlite/src/open/file/tests.rs) first observed
extra lock permissions and an accepted hard link to a displaced database
lock. The new tests passed under the ordinary umask and 0002 after giving
the temporary fixture an explicitly private parent. The adapter keeps
[volume identity and exit checks](../decisions/mobile-storage.md) in force.
No mobile storage qualification follows from a successful build.

## Apple CI

On 2027-01-01 the [Apple job](https://github.com/open-amu/ito/actions/runs/53166064462/job/164637489777)
at `2034f30d` took 81:24 of 90 minutes. Core took 30:43, native Debug
26:23, the device link 5:14 and simulator recovery 10:24. This pull request
did not run native Release. Appending it would leave 8:36.

The first change kept one Mac for a ready pull request. Manual runs and
pushes to main with native checks gained a separate Release job, build
tree and object cache. Both jobs retained the 90-minute ceiling.
The first [tests](../../tools/native/test_gate.py) failed on the missing
independent Release result. All 37 gate and workflow cases passed locally.

For the separate core, Debug and iOS jobs, see [parallel CI](parallel-ci.md).
The [gate](../../tools/native/gate.py) still checks each iOS engine step
independently of the platform archives and simulator keychain check.
