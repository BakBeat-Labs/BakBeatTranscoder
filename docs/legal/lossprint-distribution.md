# Lossprint distribution record

BBT distributes lossprint as a separate offline executable alongside BBT.
The executable includes the pinned ONNX model. BBT verifies the original
upstream executable digest before platform signing and checks the exact
lossprint CLI version at runtime. The package includes the upstream MIT
license and generated model and dependency notices.

## Model and executable

Lossprint 1.1.0 by Max Johnson is pinned at source revision
`28b72da94e596f81a0155797c32af11c6e0bfa17`. The archives and executable
digests are recorded separately for macOS arm64, Windows x64, and Linux
x86-64. Each image contains the full v1.0 ONNX byte sequence with SHA-256
`ca86c67b4035485a9c1a3b3120b4a555cb7af87b4dd28837c46b297f82c48e7d`.

The actual v1.0 model card at `29bd6198fb588e7a5528fa6bb2b8762324b2f6a5`
explicitly declares MIT and identifies the ONNX by its matching digest.
The v0.7 reference in the original binary release notices is stale.
BBT's package preserves the upstream copyright attribution and MIT text,
identifies Max Johnson (maxdj) as the model publisher, and cites the
pinned model card. The audit found no additional model redistribution
restriction or conflicting term in the pinned materials. [Pinned model card](https://huggingface.co/maxdj/lossprint/blob/29bd6198fb588e7a5528fa6bb2b8762324b2f6a5/README.md) [Pinned CLI license](https://github.com/maxdjohnson/lossprint/blob/28b72da94e596f81a0155797c32af11c6e0bfa17/LICENSE)

## Dependencies and sources

The package generates `notices/lossprint/THIRD-PARTY-NOTICES.txt` and
SBOM entries from the checksum-pinned catalogue built with
`scripts/toolchain/audit_lossprint.py`. The catalogue covers the locked CLI
normal and build dependency closure, including nested notices.
Symphonia is pinned to 0.6.1 and Tract to 0.23.4. Symphonia and `dyn-eq`
carry MPL-2.0. The corresponding-source archive includes their
checksum-verified source crates, the pinned lossprint build sources, and the
exact ONNX model and card. The crate notices missing from three registry
packages use checksum-verified upstream license files recorded in the lock.

To reproduce the audit, prepare the pinned upstream checkout with the
ONNX file in `model/model.onnx` and the locked Cargo registry sources.
Prepare the pinned model card and notice overrides listed in the toolchain
lock, naming each by its SHA-256. Pass that directory with
`--notice-inputs` and the extracted pinned binary with `--executable`.
The audit script checks the release binary, model, Cargo.lock, and all
notice inputs. Run it on the native target to recheck target-specific build
dependencies when the pins change.

## Remaining review scope

The upstream card describes the composition and processing of the training
corpus. The published records inspected here do not establish individual
training-track permissions. BBT distributes the MIT-licensed model weights
and the notice materials. It does not distribute the training corpus.
No published term was identified that conditions redistribution of these
weights on separate training-data permissions.
