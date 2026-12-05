# Phase 6 — content-only transparency: feasibility note

Investigation only. No production code changed. Companion probe:
`examples/transparency_spike.rs`.

**Result (run 2026-12-06 at the owner's request, this machine):**
`cargo run --example transparency_spike` printed
`supported alpha modes: [Auto, Inherit, Opaque, PostMultiplied, PreMultiplied]`
and `selected alpha mode: PreMultiplied` — mode negotiation and composition
swapchain creation work from a plain winit HWND on wgpu 30.

**Visual blending, first run: FAILED.** The owner's screenshot showed an
opaque rectangle, not a see-through pane. Cause: a plain HWND keeps an
opaque redirection bitmap, so the visual's alpha blends against that
bitmap instead of the desktop. The spike now sets
`WS_EX_NOREDIRECTIONBITMAP` on the HWND before surface creation (the
XAML-islands / Windows-Terminal prerequisite) and prints the chosen
format (`Bgra8UnormSrgb` here). Second run pending the owner's eyes;
until it is confirmed see-through, treat visual transparency as
**unverified**, and the go/no-go below as conditional on it.

## Question

Whole-window `LWA_ALPHA` (today's opacity) cannot exclude the chrome, and
wgpu 30's DX12 surface from a plain HWND (`DxgiFromHwnd`, the default)
offers `CompositeAlphaMode::Opaque` only. Can a DirectComposition/visual
surface give Bayan per-pixel alpha — chrome opaque, terminal content
translucent — in pure Rust on the pinned wgpu 30?

## Finding: the mechanism exists in the pinned wgpu, no new dependency

Source trail (wgpu 30.0.0 / wgpu-hal 30.0.0, cargo registry):

1. **Public knob.** `wgpu::Dx12BackendOptions { presentation_system:
   Dx12SwapchainKind::DxgiFromVisual, .. }` (wgpu-types `backend.rs:675`).
   The doc comment states it "creates a single IDCompositionVisual over
   the entire window", "supports transparent windows", and "does not have
   support from RenderDoc". An env override exists
   (`WGPU_DX12_PRESENTATION_SYSTEM=Visual`) but only through
   `from_env_or_default()`; Bayan's `gpu.rs` uses `..Default::default()`,
   which is `DxgiFromHwnd` — today the env var does nothing for Bayan.
2. **Surface target.** wgpu-hal `dx12/instance.rs:144`: with
   `DxgiFromVisual`, `create_surface` from a Win32 HWND builds
   `SurfaceTarget::VisualFromWndHandle { handle, dcomp_state }` — no
   manual composition tree needed from the caller.
3. **Alpha modes.** `dx12/adapter.rs:1364`: `WndHandle` → `[Opaque]`;
   `VisualFromWndHandle` → `[Auto, Inherit, Opaque, PostMultiplied,
   PreMultiplied]`. So `PreMultiplied` becomes selectable.
4. **Swapchain.** `dx12/mod.rs:1543`: visual targets use
   `CreateSwapChainForComposition`; `dx12/dcomp.rs` does
   `DCompositionCreateDevice2` (dcomp.dll), `CreateTargetForHwnd(hwnd,
   false)`, `visual.SetContent(swapchain)`, `device.Commit()`. All inside
   wgpu-hal — Bayan would not write COM code itself.

`examples/transparency_spike.rs` exercises exactly this path from a plain
winit window (`with_transparent(true)`, frameless), prints the supported
alpha modes, selects `PreMultiplied` when present, and clears with a
premultiplied translucent color. It isolates the present-layer question
from Bayan's renderer, opacity code, and DWM calls.

## What it would cost in the app (not done here)

- `gpu.rs`: one backend-options field + `alpha_mode` selection + a clear
  color with `a < 1.0` for the content region.
- Renderer: per-cell background alpha. Today every rect is pushed with
  alpha 255 and the clear is `a: 1.0`; content-only transparency needs
  the pane background quads to carry the opacity alpha while chrome quads
  stay 255. The vertex format already carries per-vertex alpha — this is
  plumbing, not a new rendering architecture.
- Opacity semantics: `apply_opacity` (WS_EX_LAYERED + LWA_ALPHA) must be
  bypassed in content-only mode, or the window alpha would double-fade
  the chrome. A config switch (e.g. `opacity_mode: "window" | "content"`,
  default `"window"`) keeps today's behavior untouched.
- Optional Mica/Acrylic: with a transparent composition swapchain,
  `DWMWA_SYSTEMBACKDROP_TYPE` can show through where content alpha is 0.
  Microsoft documents it as incompatible with `WS_EX_LAYERED`, so it
  belongs to content-only mode exclusively.

## Risk list

1. **Present-layer change** — the charter itself flags this as risky; it
   touches every frame Bayan paints. Needs the perf gate re-baselined
   (composition swapchains can add latency/power cost vs flip-model HWND).
2. **RenderDoc unsupported** on visual swapchains (wgpu doc comment) —
   loses a debugging tool the project may rely on.
3. **Screen capture / gui-smoke**: PrintWindow on DirectComposition
   content needs `PW_RENDERFULLCONTENT`; the hosted gui-smoke capture
   path must be re-verified (it already has WARP/PrintWindow quirks).
4. **winit interaction**: the undecorated-shadow NCCALCSIZE hack (1px
   top tweak) and `CreateTargetForHwnd` need a visual check together;
   DPI changes and monitor moves must resize the composition target
   correctly (wgpu reconfigures the swapchain, the visual offset is the
   open question).
5. **dcomp.dll availability**: Windows 8+; Bayan targets Windows 10/11,
   and build.rs already delay-loads dcomp.dll (today unused — LNK4199).
6. **Fallback**: if `DCompositionCreateDevice2` fails (remote sessions,
   stripped systems), the app must fall back to `DxgiFromHwnd` + window
   alpha, i.e. keep both paths alive.

## Recommendation

**Conditional GO for a dedicated follow-up milestone — NO-GO inside this
charter.** The mechanism is real, pure Rust, and needs no new crate; the
spike example is the first verification step. But it changes the present
layer, the renderer's alpha plumbing, and the opacity feature's semantics
— exactly the surfaces this charter forbids touching. Ship it only after:
(a) the spike runs and shows a translucent window on the owner's machine,
(b) a config-gated prototype passes the perf gate and gui-smoke, and
(c) the owner accepts the RenderDoc trade-off.

## Manual visual check (owner)

1. `cargo run --example transparency_spike` from the repo root.
2. Expect stdout: `supported alpha modes: [... PreMultiplied ...]` and
   `selected alpha mode: PreMultiplied`; a frameless window with a
   translucent teal pane (desktop visible through it).
3. If it prints only `Opaque` or exits with an error, the visual path is
   unavailable on that machine/driver — record the output; that is the
   no-go evidence.
4. Drag the window across monitors / change DPI scaling; note any black
   borders, offset content, or flicker (risk 4).
