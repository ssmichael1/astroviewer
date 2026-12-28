# AstroViewer 0.5.0

AstroViewer 0.5.0 adds interactive star inspection, smoother FITS playback and
an offline guide. It also improves recording and camera handling.

## Explore a field

- Scroll or pinch to zoom at the pointer, drag to pan and double-click to fit.
  Right-drag to inspect a region in a separate window.
- Press **T** for Auto Stretch. Preview colormaps in the Display menu and
  adjust the display limits without changing the source pixels.
- Pause a FITS sequence, scrub to a frame or step with **,** and **.**.
  Playback keeps each analyzed image together with its markers and reuses
  cached results on subsequent loops. The first pass may be slower.

## Identify and measure stars

- Open **Plate Solve** to see the overlay key. The Inspection preset shows
  solve references, additional catalog matches and unmatched detections.
  Orange diamonds mark bright detections with no assigned catalog match.
- Hover to inspect a star, click to pin its details, press **Esc** to clear
  the pin or hold **H** to hide overlays. Compact markers expand on hover
  and as you zoom in.
- The solver now uses tetra3 0.16. Optional PSF fitting and camera gain
  weighting are off by default under **Plate Solve → Advanced**. The gain
  setting affects the analysis only.
- The Focus preset can show star shapes and half-flux radius (HFR). Hover
  over HFR for the measurement definition.

## Capture and recording

- Recording receives decoded frames independently of display frame dropping.
  Stopping a recording drains the writer and reports the saved frame count.
  Recordings started in the same second receive distinct filenames.
- GigE Vision frame reassembly and camera discovery have been updated.
  Changing sources clears pending frames, background estimates and stale
  analysis. Replayed FITS measurements cannot drive autofocus.

## Upgrading

Keep your existing solver database. Check that its field-of-view range
covers your image and set the approximate horizontal field of view in
**Plate Solve**. If needed, select **Load Database…** to reopen the file.
The bundled Gaia catalog can build a default database for 5°–50° fields.

The **Help** menu includes a Quick Guide, Overlay Reference, Keyboard
Shortcuts and About AstroViewer. About lists the features compiled into
your copy. Platform setup and camera requirements are in the [README](README.md).
