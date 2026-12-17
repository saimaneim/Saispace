# saispace design system

A dark, dense, sober and fast desktop tool to orchestrate agents and project knowledge (references with high technical density: Linear, Raycast, T3 Code). No needless ornament and no generic dashboard look. Few manual controls in the UI: the AI configures everything through MCP and the CLI.

## Visual identity and color palette

The interface is built on layers of decreasing luminance with depth, dropping 1px borders in favor of direct contrast between surfaces and intentional spacing. Neutral grays with no blue tint (saturation 0).

### Surface tokens
- `void` (`#141414`): window base and main work area.
- `carbon` (`#1a1a1a`): side panels and structural containers (sidebar, activity feed, memory and context readers).
- `obsidian` (`#212121`): interactive content blocks, inputs, rows, code blocks and structured sections.
- `elevated` (`#2a2a2a`): active state of selected items, open tabs and floating menus.
- `graphite` (`#333333`): hover or stronger focus on elevated surfaces.
- `smoke` (`#444444`): subtle delimiting, secondary accent bars and separators only where structure demands it.

### Text and contrast tokens
- `paper` (`#f5f5f5`): primary text of top hierarchy, titles and active values.
- `bone` (`#e8e8e8`): standard body text in rows and active content.
- `mist` (`#d4d4d4`): secondary text and readable paragraphs.
- `fog` (`#9a9a9a`): metadata, secondary labels, keyboard shortcuts and inactive icons.
- `ash` (`#6b6b6b`): visual separators, disabled text and empty indicators.

### Brand accent and semantics
- `accent` (`#e2f928`): the single saispace electric accent. Used for the primary action, the active selection marker in navigation and lists (`w-0.5 bg-accent`), the logo accent and accessible focus rings (`ring-2 ring-accent/40`).
- `pulse-green` (`#22c55e`): active states, findings and successful confirmations.
- `status-amber` (`#f59e0b`): configuration, paused states and unsaved-change warnings.
- `coral-red` (`#ef4444`): destructive actions, corrections, errors and blocked states.
- `signal-teal` (`#06b6d4`): references, patterns and `Why` blocks.
- `iris` (`#6366f1`): architecture, agent metadata and `Where` blocks.

### Memory chips
- `decision`: `accent` (`bg-accent/12 text-accent`).
- `architecture`: `iris` (`bg-iris/15 text-iris`).
- `bugfix`: `coral-red` (`bg-coral-red/12 text-coral-red`).
- `pattern`: `signal-teal` (`bg-signal-teal/12 text-signal-teal`).
- `config`: `status-amber` (`bg-status-amber/12 text-status-amber`).
- `discovery`: `pulse-green` (`bg-pulse-green/12 text-pulse-green`).
- `preference`, `session_summary`, `note`: neutral tones on `obsidian` and `elevated` (`text-bone` / `text-mist`).

### Controlled shadows
- `--shadow-popover`: `0 10px 30px -4px #00000080` for dropdowns and pickers.
- `--shadow-modal`: `0 24px 48px -12px #000000b3` for modals and search dialogs.

## Typography and density

- **Single typeface:** Plus Jakarta Sans Variable, loaded locally through `@fontsource-variable/plus-jakarta-sans`.
- **Monospace:** JetBrains Mono only, for the context editor, topic keys, technical paths and code blocks.
- **Language and case:** English by default with Spanish as an option; sentence case everywhere. No `uppercase` or decorative small caps.
- **Type scale:** 15px base. Detail titles `text-lg` (18px) or `text-base` (16px), content `text-sm` (14px), metadata and labels `text-xs` (12px); numbers and relative times use `tabular-nums`.

## Sizes, controls and radii

- **Standard rows:** fixed `h-10` (40px) for projects and technologies.
- **Form controls and inputs:** `h-9` (36px).
- **Compact actions and icons:** secondary action buttons `h-8` or `h-7`.
- **Icons:** Lucide React at `w-4 h-4` (or `w-3.5 h-3.5` in nested trees and chips).
- **Consistent radii:**
  - `rounded-md` (6px) for buttons, inputs and interactive rows.
  - `rounded-lg` (8px) for popovers, menus, structured blocks and tab groups.
  - `rounded-xl` (12px) for modal dialogs and main reading containers.
- **Window frame:** the window is transparent (`transparent: true` in `tauri.conf.json`) and `#root` paints the base with a 12px radius, `overflow: hidden` and a 1px inner hairline (`#ffffff14`). A maximized window drops the radius (`html.is-maximized #root`), since it sits flush against the screen edges. Corners depend on the desktop compositor.
- **Transitions and stability:** immediate response `≤ 150ms` (`120ms` standard for hover, focus, popovers and modals; `150ms` at most for the sidebar width). Strict respect of `prefers-reduced-motion`, `overscroll-contain` in modal containers and reserved height on first loads to avoid layout jumps. Screens paint from the last known data while fresh data loads.

## Icons and history rows

- **Technology icons:** `TechIcon` resolves brand logos and draws them at 28px (`h-7 w-7`) on the default tile; rows use 24px (`h-6 w-6`). Near-black logos are inverted (`filter: invert`) instead of sitting on a white tile. When no library ships a logo, the fallback is the brand initial, tinted with the brand color (AWS orange, Docker blue…).
- **Agent icons:** every agent keeps its own logo; `gemini-cli` maps to Gemini and `antigravity` to Google Antigravity, and `mcp` to Model Context Protocol.
- **History rows:** time on the right, aligned; the kind is a chip after the title only for memories (commit titles already start with their type). Filters carry a label next to the icon, and each day header shows the date plus the number of events.

## Context tab hierarchy

Only standard repo files: saispace keeps no context of its own outside them.

1. **Guidelines:** root files (`AGENTS.md`, `CLAUDE.md`, `DESIGN.md`), expanded by default. `AGENTS.md` opens on entry.
2. **Skills:** skill folders (`.agents/skills/*`, `.claude/skills/*`), collapsed by default. The counter counts skills (folders), not files. Each skill is a subgroup with its files (`SKILL.md`, references).
3. **Rules:** operational rules (`.agents/rules/*`, `.cursor/rules/*`), collapsed by default.
4. **Other:** remaining context files, collapsed by default.
5. **Live filter:** a search field on top that immediately expands matching groups and skills.
6. **Paths:** clean names with a native tooltip showing the full path on hover.
7. **Default preview:** Markdown (`.md`, `.mdc`) opens rendered; JSON, TOML and YAML open in the editor.

## Memory and Markdown rendering

- Clean presentation with no raw markers and no `dangerouslySetInnerHTML`.
- Structured blocks (`What:`, `Why:`, `Where:`, `Learned:` with or without Markdown bold, and `**Key**:`) grouped with their content into sections on `obsidian/60` with a subtle role bar, a readable `fog` label (no `uppercase`) and `bone`/`mist` text.
- Controlled reading width (~70 characters of prose, `max-w-[76ch]` containers).
- Long content (paths, code, memory lines) never overflows a dialog or card: wrap it or scroll it.

## Forbidden

- 1px borders (`border`, `border-b`, etc.) to split blocks.
- Gradients, glows, neon, glassmorphism or `backdrop-blur`.
- Heavy shadows with raw RGBA values in classes (`shadow-[...rgba(...)]`).
- Slow (`> 150ms`) or springy animations and `transition-all`.
- Decorative filler text and padded cards with dead space.
