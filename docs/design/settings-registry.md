# Contributing a Settings entry

Put the setting in the existing section, tab and group where someone would look
for that task. In `src/ui/hex/settings/registry.rs`, add one entry with a stable
canonical ID, label, help, safe search words, control type, availability
predicate, order and its existing renderer or handler. Keep aliases for moved
settings. List child action keys on their owning entry so actions resolve to
the same setting. Expose dynamic families through their producer's metadata.
Keep the producer's drafts, callbacks, validation and atomic save group together.
Search only safe metadata. Never index values typed or saved by the user.

A new tab needs a distinct recurring task and a clear name. A lone field or a
long list belongs in an existing tab. Offer a tab only while it has eligible
entries. Daily check and What changed depend on eligibility and release notes,
respectively. Keep Sync out of ordinary search.

Start with one left-aligned column up to 720 px. Use a second only when two
independent groups each have at least two meaningful eligible settings and
similar natural heights at the available width. A third also needs three such
groups and sufficient width. Status, help, and a lone setting do not earn a
column. Use shared row and card components and let a tall tab scroll.

Extend the registry tests for every migrated tab and confirm that labels and
aliases find their canonical entries. For changes that render a tab, report its
height and overflow at 1320 × 800. The initial registry covers Updates metadata
for Application and Source. The existing Updates renderer still owns both
surfaces, and section migrations will add the rest of the settings.
