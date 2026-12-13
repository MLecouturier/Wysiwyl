# Wysiwyl — Quickstart

*[Français](QUICKSTART.fr.md)*

Wysiwyl turns a picture into music: one or more synthesizers scan the image
column after column, and each pixel becomes a note — its hue picks the pitch,
its brightness the rhythm. Five steps are enough to go from an empty window to
a four-synth performance.

The same guide opens inside the app on the first launch, and again after each
update (footer book button to reopen it at any time).

## 1. Load an image

The window opens empty: the viewer waits for a picture, and no synth is
listed yet.

![Wysiwyl at startup, no image loaded](wysiwyl_1.png)

**Browse** (bottom left of the viewer) opens an image — png, jpg, jpeg, bmp or
gif — or a `.wysiwyl` session. The grid follows the image: one pixel of the
picture is one note.

![An image loaded, the grid matching the original size](wysiwyl_2.png)

**Columns** sets how many pixels wide that grid is. Fewer columns mean bigger
pixels and fewer notes: below, 207 columns turn the photo into a coarse
mosaic you can play. Double-click the count to type an exact value.

![The same image with the grid reduced to 207 columns](wysiwyl_3.png)

The adjustment sliders (brightness, contrast, posterize…) change the picture
the synths read, not the file: they are a way to shape the music.

## 2. Add a synth

The **+** button in the Synth·s header adds a synthesizer. Each one owns three
things:

- its **MIDI output**: the port the notes are sent to, and the channel on it;
- its **color**, used to draw its zones and its highlight on the image;
- its **mode**: *Monophonic* plays the hue as a single note, *Polyphonic* reads
  red, green and blue independently and plays a one-to-three-note chord.

![A single synth card, no zone drawn yet](wysiwyl_4.png)

Nothing sounds yet: a synth without zones reads nothing.

## 3. Draw zones

Arm a zone tool on the card — **rectangle**, **lasso** or **magic wand** — then
drag over the image. Only the pixels inside the zones will play.

![Two zones on the image: a lasso around the graffito, a rectangle on the stripes](wysiwyl_5.png)

While a tool is armed:

- **drag** adds pixels to the zones;
- **Alt+drag** removes pixels;
- **Shift+drag** toggles silences (a pixel that keeps its place in the rhythm
  but does not sound).

The magic wand's tolerance field sets how far its selection may stray from the
clicked color.

## 4. Multiply the synths

Add more synths and give each one its own zone: they play together, each with
its port, channel, color, scale and note range. Here, four synths watch four
different parts of the picture.

![Four synths, each with its own zone](wysiwyl_6.png)

## 5. Play

Press **Space** — or the **Play All** button — and the image is read column
after column, in tempo. Every synth plays its own zone at its own tempo ratio.

![The four synths playing](wysiwyl_7.png)

**Shift+Space** is the kill switch: it stops everything and cuts every note at
once. Opening another file is locked while the synths run.

### No sound?

Wysiwyl only sends MIDI — it makes no sound by itself. A synth stays silent
until an instrument listens to the port it targets:

- a software instrument or a **DAW**, listening to a port Wysiwyl sends to;
- on macOS and Linux, the app also publishes its own virtual port, named
  **Wysiwyl**, which the DAW sees as a MIDI input;
- Windows has no virtual ports: install [loopMIDI](https://www.tobias-erichsen.de/software/loopmidi.html)
  and route Wysiwyl through it.

## Going further

- **Save the session** as a `.wysiwyl` file: the image, the adjustments, the
  LFOs and every synth with its zones are stored in one self-contained file.
- **LFOs** (under the image) modulate brightness, contrast and the other
  adjustments live, turning a still picture into a moving score.
- **Scenes** save combinations of synths and launch them together, on the next
  beat or the next bar.
- The footer's **help button** turns tooltips into explanations: hover any
  control to read what it does.

Back to [README](../README.md) · [Keyboard shortcuts](../README.md#keyboard-shortcuts)
