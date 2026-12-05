COSMolKit 0.6.5 — native molecular layout and CTfile isotope interpretation
https://github.com/cosmol-studio/COSMolKit
Source revision: 949522a81e7830a0bec03c7beff3812d6ed12d88

wisp-app's optional native-chemistry feature uses the published Rust package
with default features disabled and the depict bundle enabled. GPUI opts in;
ordinary headless builds do not.
The same pinned cosmolkit-core package provides direct periodic-table access
for relative isotope offsets; it was already a transitive engine dependency.
Wisp calls the in-memory SMILES/MOL parsers,
2D coordinate generator and MOL writer; it retains its existing native renderer.
MOL/SDF layouts retain original coordinates and bond orders as a separate view.
No Python, JavaScript, WebAssembly, WebView, external binary or runtime download
is used. The library is unmodified; Cargo.lock records package checksums.

LICENSE.txt is the complete upstream license/third-party notice from the above
revision, with trailing spaces removed. The unmodified upstream file has
SHA-256 f083f4dceec01c92613827c3aa115d8908fc17c25a8ea16f042c82503a2595b2.
CoordGen-LICENSE.txt accompanies the upstream native coordinate-generation code
(SHA-256 12e9b471befd743e320709a2fb7b113f1097dd410a50d44f78ef74919a982afa).
The standard GPUI packaging script includes this directory in third-party notices.

The integration does not claim complete RDKit parity. Non-tetrahedral stereo,
query/extended formats and cases rejected by graph validation retain visible
limitations. See docs/gpui-parity.md, Native SMILES stereochemical layout and
Native CTfile isotopes and generated diagrams.
