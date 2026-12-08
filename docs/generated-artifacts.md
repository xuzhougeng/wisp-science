# Generated files in assistant replies

Each assistant reply with generated artifacts has a **Generated · N** entry
(**已生成 · N** in Chinese). Open it to browse a directory hierarchy built
from the files associated with that reply, using the same workspace-location
rules as the right-side artifact panel. This does not list unrelated project files.

When a reply generated four outputs or fewer, the entry starts expanded with
its folders open, and each current image file is shown as an inline thumbnail
(the whole figure, scaled to fit) that opens the preview when clicked. Longer
lists start collapsed, with images as rows in the tree. Either form can be
collapsed or expanded from the entry's summary.

Selecting a generated table with five or more columns in the reply opens a
window-width preview. Escape or **Close preview** returns to the reply at the
same scroll position. Tables in the Artifacts pane also have an **Expand table**
button, including tables with fewer columns.

In a collapsed list, folders start collapsed and show their total descendant
artifact count. Root
files and inline outputs appear directly in the list. Open nested folders to
find files with identical names in different directories. Clicking a file keeps
the existing artifact preview behavior, including its Open in center action;
superseded outputs remain disabled and labelled. The expanded list scrolls
within a bounded height.

Use Tab to focus a disclosure and Enter or Space to expand/collapse it. These
are inline disclosures, not overlays. Closing and reopening the Generated
section preserves folder expansion while the reply remains mounted. Artifact
updates also preserve those choices, including when a later reply regenerates
one of the files and changes this reply's Generated count.

Manual smoke: generate many outputs across nested directories, open Generated,
check counts, expand individual folders, preview a file, and use Open in center.
Check a narrow window, keyboard toggling, root files and duplicate basenames.

The artifact preview opens an image fitted to its viewport (the zoom label reads
**Fit** / **适应**), so a tall figure is shown whole. Clicking the label switches
to 100% (full width); the zoom buttons and the wheel step from 100%; the **Fit**
button returns to the fitted view. The center and side-panel previews keep
opening at 100%.

An open artifact preview stays in place while background tools produce or update
other outputs. Its zoom, provenance tab, and unsent code edits are preserved;
image navigation updates as new images become available. Selecting another image
loads that image and its provenance.

An image opened from the **Files** pane (a workspace folder, a server folder, or
a search result) uses the same previous/next buttons and ←/→ keys to step
through the other images in that folder, in the order the pane lists them, so a
batch of generated figures can be browsed without closing the preview. The
sequence wraps from the last image to the first and back. Search results step
only through hits in the same folder. The list is taken when the image is
opened; images added to the folder afterwards appear after reopening one.

Manual smoke: in Files, open one of several PNG/SVG figures in a folder, step
with the buttons and arrow keys past both ends, and check that a Markdown or CSV
file in the same folder opens without image navigation.

Session artifact move/delete previews resolve absolute references through the
registered workspace root, including macOS `/var` and `/tmp` aliases. Files are
validated under the physical root while preserving their relative suffix;
symlinks inside the workspace, external paths and project-state files remain
ineligible. This also keeps shared snapshot ownership and crash recovery tied
to the exact physical workspace.

Manual smoke: open a figure while analysis continues, zoom in, switch provenance
tabs or edit the recorded code, and let tools save more outputs. Check that the
preview does not flash or reset, new images are reachable with the navigation
buttons and arrow keys, and Escape closes the preview immediately after opening.
