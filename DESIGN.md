# UI/UX Design System and Agent Playbook

This document captures the design language visible in this project and turns it into a reusable method for designing other products. It is written for both people and capable AI agents: use the principles to make decisions, use the tokens and examples as a reference implementation, and adapt product-specific values only after stating why.

The project-specific values below describe the current Discord Quest Helper interface. They are evidence from its source code, not universal brand requirements. The reusable rules are the decision process, semantic roles, interaction completeness, and quality checks that follow.

## 1. Design intent

### Product character

The interface is a focused desktop utility for monitoring and operating ongoing work. Its visual language is **calm, precise, compact, tactile, and quietly expressive**. It uses a cool blue-gray neutral foundation, a recognizable indigo action color, clear status cues, and soft inset or raised surfaces. The UI should feel like a dependable instrument: information is easy to scan, actions feel deliberate, and feedback makes system state legible.

Carry these qualities into other products by translating them into that product's domain. A financial console may need more restraint and stronger numeric alignment; a creative tool may use more expressive surfaces; a mobile consumer app may need more generous spacing. Keep the underlying priorities—clarity, semantic consistency, responsive feedback, and controlled visual emphasis.

### Hierarchy of decisions

1. **User intent and domain truth** decide what the interface must communicate and what actions are safe.
2. **Information architecture** decides what belongs together and what must be found first.
3. **Semantic components and design tokens** express those decisions consistently.
4. **Craft** shapes density, typography, surfaces, motion, and polish without obscuring the task.
5. **Evaluation evidence** decides whether the result is ready or what should return for revision.

Do not begin with decoration. A screen is successful when the right user can understand the current state, choose the next action, and recover from a problem.

## 2. Design declarations and responsibilities

Before producing a substantial screen or flow, create or identify the smallest useful declarations below. They may be sections of one brief or separate files. Keep each source responsible for one kind of decision.

| Declaration | It answers | Include |
| --- | --- | --- |
| `spec` | What must work for the user? | Audience, intent, task flow, information regions, states, edge cases, and acceptance criteria |
| `domain` | What is true and safe in this product area? | Terminology, business or operational rules, risk meanings, permissions, sensitive data, and irreversible actions |
| `craft` | What makes the interface well made across contexts? | Hierarchy, density, typography, feedback, responsive behavior, accessibility, motion, and anti-patterns |
| `design` | What is the visual system and how is it applied? | Visual intent, semantic tokens, token relationships, themes, component states, and fallback rules |
| `components` | Which component communicates each meaning? | Component roles, allowed variants, states, composition boundaries, and distinctions between lookalikes |
| `template` | What page structure fits this task? | App shell, region layout, navigation, density, and structures to avoid |
| `skill` | When and how should the declarations be applied? | Trigger conditions, ordered workflow, references to load as needed, and known failure patterns |
| `evaluator` | How will readiness be decided? | Page type, evidence sources, rubric, blocking defects, iteration feedback, and stop conditions |

The first six define design decisions; `skill` makes them enter the production workflow; `evaluator` checks the result. A document that exists but is never consulted is not an effective constraint. An implementation step must identify which declaration it relies on, and a review finding must point back to the declaration that needs revision.

## 3. Visual language and tokens

### Atmosphere and palette

The current palette is cool, slightly blue-violet, and low contrast in large surface areas, with indigo reserved for primary emphasis. Use color to identify role and state, not to fill every available surface.

| Semantic role | Current light reference | Current dark reference | Use |
| --- | --- | --- | --- |
| Canvas / `background` | `hsl(225 30% 96.5%)` · `#F3F5F9` | `hsl(225 25% 9%)` · `#11141D` | Main application canvas |
| Main text / `foreground` | `hsl(224 35% 14%)` · `#171E30` | `hsl(210 40% 98%)` · `#F8FAFC` | Titles and primary content |
| Raised surface / `card` | `#FFFFFF` | `hsl(225 22% 13%)` · `#1A1E28` | Workspace, cards, dialogs |
| Primary / `primary` | `hsl(235 86% 65%)` · `#5966F3` | `hsl(235 86% 72%)` · `#7A84F5` | Main action, active selection, progress |
| Secondary / `secondary` | `hsl(225 26% 93.5%)` · `#EAECF3` | `hsl(225 20% 18%)` · `#252936` | Quiet controls and grouped surfaces |
| Muted / `muted` | `hsl(225 26% 94.5%)` · `#EDEFF5` | `hsl(225 20% 16%)` · `#212530` | Recessed areas and low-priority fills |
| Secondary text / `muted-foreground` | `hsl(222 14% 43%)` · `#5E687D` | `hsl(215 20.2% 65.1%)` · `#9DA6B5` | Descriptions, metadata, supporting labels |
| Border / `border` | `hsl(225 22% 88%)` · `#DADDE7` | `hsl(225 17% 25%)` · `#353A4B` | Group boundaries and control edges |
| Destructive / `destructive` | `hsl(0 72% 49%)` · `#D72323` | `hsl(0 72% 62%)` · `#E45858` | Errors and dangerous actions |

These hex values are rounded conversions of the HSL tokens in `src/style.css`; the HSL values are the source of truth. In another product, preserve the role map and derive a palette from its brand, contrast needs, and light/dark surfaces rather than copying Discord indigo.

Use a semantic token such as `--primary` or `--border` instead of repeating literal colors. Keep status semantics distinct: success, warning, error, informational, neutral, and unknown must not collapse into one generic badge color. A domain declaration decides what a status means; the design system decides how that semantic role is rendered. Never communicate state by color alone.

### Typography

- Use a platform-aware sans stack that renders the user's language well. This project uses `Segoe UI Variable`, `Segoe UI`, `Microsoft YaHei UI`, then `system-ui`.
- Establish a small type scale with distinct jobs: page title, section title, control label, body, helper text, and compact metadata. Use weight and spacing to establish hierarchy before adding color or containers.
- Keep supporting copy readable and visibly secondary. Avoid excessive uppercase labels, unnecessary tracking, and tiny all-purpose text.
- Use tabular numerals for values that users compare or monitor; align numeric columns consistently.
- Wrap headings intentionally (`text-wrap: balance` where appropriate); prevent long labels from forcing layout overflow.

### Shape, surface, and depth

- The reference base radius is `12px`, with related smaller control radii and larger nested-container radii. The app shell uses a more generous `20px` workspace corner; common inputs use about `10px`.
- Preserve a coherent radius scale. Nested surfaces should have a clear parent-child relationship; the inner corner should visually account for its inset from the outer edge.
- Separate regions primarily through spacing, tonal surfaces, and fine borders. Use a small number of elevation levels: canvas, workspace/card, inset control, and temporary overlay.
- The project uses subtle highlights, shallow inset edges, and soft low-contrast shadows to make controls feel tangible. Keep these effects localized. Avoid turning every element into a floating card or using blur/glass as a default material.
- Give stronger depth to an overlay only when its stacking and interaction role require it. Do not rely on shadow alone to distinguish selected, focused, or dangerous states.

### Spacing and density

Use a spacing scale and apply it consistently. The reference desktop shell uses a compact 12px layout gap, a 56px navigation rail, 24px content inset on wide screens, and a 48px workspace toolbar. These are implementation examples, not fixed rules for every viewport.

Make density serve the task. Monitoring and settings interfaces may be compact, but row separation, labels, and hit areas must remain legible. Marketing and exploratory experiences generally need more open space. Do not make every region equal in size or weight: reserve the largest visual emphasis for the primary task and its most important evidence.

## 4. App shell and page composition

The project's shell is organized as a narrow persistent utility rail beside a contained workspace with its own toolbar and scroll region. Settings may add a secondary section navigator; immersive views can remove outer framing when the task itself needs the full area. This creates a strong, reusable pattern for desktop tools:

1. Keep global destinations stable and recognizable.
2. Give the active destination a persistent non-color-only marker.
3. Separate global navigation, page-level controls, and task content.
4. Keep scrolling inside the content region when the shell itself must remain fixed.
5. Use a secondary navigator only when a long page genuinely benefits from section-level wayfinding.

For other page types, choose structure by task rather than copying this shell. A dashboard, editor, onboarding flow, content page, and mobile app have different optimal skeletons. Decide the primary region, supporting regions, and action placement from the user's mental model before choosing cards or columns. Constrain long-form content width, and make responsive breakpoints occur when content no longer fits—not simply at conventional device labels.

## 5. Components and semantic use

Use a shared component system as a vocabulary, not just a collection of matching shapes. Each component should have a documented purpose, suitable contexts, variants, and states.

- **Buttons:** one visually dominant primary action per decision area. Use secondary, outline, and quiet/ghost treatments for supporting actions. Label actions with the outcome (`Save changes`, `Retry`, `Open settings`), not generic verbs. Show disabled and loading states, and prevent duplicate submission.
- **Navigation items:** communicate destination and current location. Icon-only controls need accessible names and a tooltip or adjacent label where discovery is not obvious.
- **Cards and panels:** group related information. Avoid nesting many equivalent cards; use headings, spacing, and dividers only when they improve scanning.
- **Inputs:** retain a visible label beyond entry, provide help and inline errors, preserve focus indication, and distinguish read-only, disabled, invalid, and valid states.
- **Tabs and segmented controls:** use tabs for related views in one space; use a segmented control for a small mutually exclusive mode choice. Do not use tabs as unrelated global navigation.
- **Badge and tag:** use a badge for an attached status or count; use a tag for a category or removable attribute. Do not flatten state, risk, type, and environment into visually identical labels.
- **Dialog, drawer, menu, and popover:** choose based on interruption, content complexity, and anchoring. Destructive or irreversible actions must explain consequences and offer a safe exit.
- **Toast and inline feedback:** confirm completed actions and explain recoverable failures. Put an error near the affected object or field; include a recovery action when one exists.
- **Progress and loading:** use progress for measurable work; use a stable skeleton for loading page/list structure; use a short spinner for brief action-level waits. Preserve layout to avoid jumps.

Prefer the repository's existing components and variants. Extend them through semantic tokens and shared rules before inventing a one-off visual treatment.

## 6. Interaction contract and states

Design the complete state flow, not only the successful screenshot. For every meaningful region or action, account for the states that apply:

| State | Required user understanding |
| --- | --- |
| Initial / idle | What is available and what action starts the task? |
| Loading / pending | What is happening, what remains stable, and can the user still act? |
| Empty / no results | Why is there no content, and what can the user do next? |
| Success / complete | What changed or finished, and what is the next useful action? |
| Error / unavailable | What failed, what was affected, and how can the user recover or retry? |
| Disabled / permission-limited | Why is the action unavailable, and what prerequisite is missing? |
| Selected / active | Which item, view, or mode is currently in effect? |
| Destructive / irreversible | What will be lost or changed, and how can the user safely cancel? |

The precise state set depends on the task. Model transitions explicitly: trigger, visible response, completion or failure, cancellation, retry, and persistence. Every important control must produce visible feedback, even when the result is a local simulation. Do not show a control that appears actionable but has no outcome. For asynchronous work, protect against duplicate starts and stale responses; keep progress attached to the item being acted on.

Use direct, concise, localized language. State the problem and next step in error messages. Explain unusual permissions or modes at the point where they matter. Preserve user input after recoverable errors. Confirm consequential actions in terms of their actual effect rather than asking a vague “Are you sure?”.

## 7. Motion and response

Motion is feedback and orientation, not decoration. The reference uses short 120–240ms control and list transitions, a restrained easing curve, small press/enter shifts, and a theme transition tied to the theme control. Preserve continuity when content changes, but do not animate every component equally.

- Use motion to show cause and effect, a state change, or spatial continuity.
- Prefer opacity and transform for small transitions; avoid animating layout-heavy properties without a clear need.
- Keep response immediate; long transitions make controls feel slow.
- Respect `prefers-reduced-motion`; remove nonessential movement while preserving state feedback.
- Do not add bounce, elastic overshoot, or stagger merely to make a page feel lively.

## 8. Accessibility, localization, and resilience

- Use semantic elements and a logical DOM/tab order. Keyboard users must reach every action and see a clear `:focus-visible` indicator. Never remove focus styling without an equally visible replacement.
- Meet WCAG AA contrast targets as a baseline: 4.5:1 for normal text and 3:1 for large text and meaningful UI boundaries. Test the actual foreground/surface pairing in both themes.
- Pair color-coded statuses with text, icon, shape, or another non-color cue. Give icon-only actions accessible names; associate labels with fields; keep dialogs keyboard-operable and focus-contained.
- Maintain touch targets of at least 44×44px where touch input is expected. Keep scrollable areas, fixed controls, safe areas, and narrow viewports usable.
- Support content growth: translation, long names, plural forms, font scaling, and right-to-left layout where the product requires it. Avoid hard-coded widths that assume one language.
- Use locale-aware dates and numbers. Do not rely on placeholder text as the only field label or on truncation to hide essential meaning.
- Handle unavailable data and broken assets explicitly; preserve useful context while the user recovers.

## 9. AI agent workflow

Follow this order for a new UI or a substantial redesign:

1. **Read the existing system.** Inspect the project's design tokens, components, routes, page shells, localization, and interaction conventions. Keep unrelated worktree changes intact.
2. **Clarify the task contract from available evidence.** Identify user, goal, main action, constraints, non-goals, and domain risks. Mark assumptions rather than silently treating them as facts.
3. **Write the functional spec.** Define information regions, navigation, success flow, edge cases, permissions, loading, empty, error, and acceptance criteria.
4. **Choose the page skeleton.** Match the user's task and domain. Reuse a validated template if one exists; adapt its structure rather than copying its content.
5. **Map semantics to components.** Distinguish statuses, categories, risk, actions, and navigation before selecting component variants.
6. **Apply the design tokens.** Use named semantic values for color, type, spacing, shape, surface, motion, and layer order. Derive variants from base tokens. If a required token or component is missing, record the gap and use a documented fallback; do not silently invent a permanent visual rule.
7. **Implement all relevant states and responsive behavior.** Make actions, focus, loading, errors, recovery, and reduced motion part of the design from the start.
8. **Evaluate the actual rendered artifact.** Inspect screenshots at the target viewport, page structure, console/runtime health, and important interactions. A source-level impression is not proof that the rendered result works.
9. **Return specific findings to their source.** Map each issue to `spec`, `domain`, `craft`, `design`, `components`, or `template`; propose the smallest useful correction and reevaluate it.

Load detailed references only when the task reaches them: domain rules when handling risky data or actions, component semantics when choosing patterns, responsive and motion rules when implementing those states, and evaluator criteria before acceptance. This keeps the instructions useful without flooding every task with unrelated detail.

## 10. Evaluation rubric

First identify the page's primary job. Use the same quality dimensions across product types, but shift their importance to match that job. A marketing page needs stronger brand expression; a console needs stronger task completion; a dashboard or documentation page needs stronger information architecture and trust.

Review each dimension with observable evidence, not a general impression:

| Dimension | Review question |
| --- | --- |
| Product intent | Can the user tell who this is for, what matters now, and which action advances their goal? |
| Domain trust | Are terminology, claims, permissions, risk, and sensitive information represented correctly? |
| Information architecture | Are grouping, hierarchy, navigation, density, and reading order suited to the task? |
| Interaction readiness | Do controls work, give feedback, cover relevant states, and offer recovery? |
| System craft | Are type, spacing, color roles, shapes, surfaces, components, and responsive rules coherent? |
| Visual expression | Does the visual voice fit the product and feel deliberate rather than default or interchangeable? |

For every finding, record the affected screen/region, evidence, severity, user impact, source declaration, and next change. Use a blocker when a primary task is broken, a critical domain rule is wrong, important content is unreadable, or the interface leads to an unsafe/irrecoverable action. Do not let a high average score conceal a blocking failure.

Acceptance means: the intended task is understandable; required states and recovery paths exist; high-impact domain rules are correct; controls behave as presented; the rendered layout is readable at its target sizes; the design system is consistent; and keyboard, contrast, and reduced-motion basics hold. Stop iterating when the stated acceptance criteria are met or when evidence shows a concrete blocker that requires new product or system input.

## 11. Anti-patterns to avoid

- A screen that looks complete but omits loading, empty, permission, error, or recovery states.
- A generic grid of equal cards where every section competes for attention.
- A fresh gradient, glass layer, oversized radius, or shadow without a semantic purpose.
- Literal colors, spacing, type, radii, or durations that bypass the token system.
- Status, category, and risk encoded through one indistinguishable badge style.
- Controls without clear labels, focus, loading/disabled states, or visible outcomes.
- A page skeleton chosen because a filename or screenshot looks similar rather than because the task matches.
- Motion that delays the task, ignores reduced-motion preferences, or signals nothing.
- A review based only on source code or a single attractive screenshot.
- Vague feedback such as “make it more polished.” Replace it with a located observation, user impact, and actionable correction.

## 12. Source notes

The project reference values and recurring interface patterns were derived from `src/style.css`, the shared UI components under `src/components/ui/`, the app shell in `src/components/AppNavigation.vue`, and the settings and quest views. The reusable workflow and declaration/evaluation model were synthesized from the [Vibe Designing Playbook](https://alibaba-cloud-design.github.io/vibe-designing-playbook/), including its Design I/O, design declarations, dynamic interaction, evidence-based review, and lexicon sections.
