---
name: Bex landing page
description: The real window inside the app icon, drawn at the size of the page.
colors:
  ground: "#f9f2f6"
  white: "#ffffff"
  ink: "#35082a"
  ink-soft: "#6d4463"
  on-ink-soft: "#dcbdd2"
  edge: "#c79dba"
  plum: "#9e3180"
  rose: "#d03772"
  coral: "#ff7b63"
  shade: "#4a0a38"
  coral-faint: "#b04a4c"
  orchid: "#cf79b6"
  orchid-faint: "#a44588"
  loading: "#f3f3f3"
typography:
  display: { fontFamily: "Bex Page Sans", fontSize: "clamp(5rem, 3.4rem + 5.6vw, 8.5rem)", fontWeight: 650, lineHeight: 0.95, letterSpacing: "-0.045em" }
  headline: { fontFamily: "Bex Page Sans", fontSize: "clamp(2rem, 1.35rem + 2.3vw, 3.25rem)", fontWeight: 600, lineHeight: 1.08, letterSpacing: "-0.025em" }
  body: { fontFamily: "Bex Page Sans", fontSize: "1.0625rem", fontWeight: 400, lineHeight: 1.6 }
  small: { fontFamily: "Bex Page Sans", fontSize: "0.9375rem", fontWeight: 400, lineHeight: 1.5 }
rounded: { key: "6px", window: "8px", button: "12px", folder: "18px" }
components:
  button: { backgroundColor: "{colors.ink}", textColor: "{colors.white}", rounded: "{rounded.button}", padding: "15px 26px 16px" }
  button-hover: { backgroundColor: "{colors.plum}" }
---

# Design System: Bex landing page

## Overview

**Creative North Star: "The icon holds the window."** The icon is three stacked folder tabs. The page draws such a
stack once, 1,300 pixels wide, seen from the front: four coloured tabs in a row, and the real Bex window in the folder
whose tab was chosen. In the middle there is one dark room for speed. The
stack comes back once at the end and holds the download. Everything else is type on a quiet ground.

One light form: the pictures are of a light window, and the people who come sit at an office PC. The first screen is the
part the owner chose. On a wide screen, keep it as it is. Its one line in bold ink beside the button is about speed; the
numbers stay in the speed section.

## Colors

All from `assets/icon.svg`.

- Each tab has one colour for good, whatever is open: Folder **coral** (#ff7b63) with ink on it, S3 **rose** (#d03772),
  Storage **plum** (#9e3180) and Terminal **shade** (#4a0a38), these three with white. Light to dark, as in the icon.
  The frame around the window takes the colour of the open tab. White on rose is the tightest pair, 4.7 to 1.
- Coral is also the front folder at the end, Bex's bars, text selection and the outline of the button that belongs to the
  bars. Rose is also the middle folder at the end and the focus ring on the light ground. Plum is also the last folder at
  the end and the hovered button.
- **Ink** (#35082a) is shade, the icon's shadow, made darker: text, button, and the ground of the speed section.
- **Orchid** (#cf79b6) is the icon's plum made light enough for the dark ground. It is File Explorer's bars, nothing else.
- The faint tones end a bar. They keep 3 to 1 against ink; a gap of 2 pixels parts the two.
- **Edge** (#c79dba) outlines the one key that is drawn (Space) and the Quick Look picture.

## Typography

One family, two widths. 125 percent for the name, 112 to 118 for headings, because the window is wide; normal width for
text. It is Mona Sans, subsetted and renamed (see README.md).

## Layout

Everything is aligned to the left and right edges of the window, 1,300 pixels at most, so that the picture inside the
folder is shown at its own 1,280. The room between sections is `--room`, 72 to 124 pixels.

Widths where the layout changes are in em, so that somebody with larger text gets the narrower page: 77.5em (1,240 pixels)
the caption stands beside the tabs; 56.25em (900) one column, and Quick Look under its words; 45em (720) narrower tabs, so
that the four never pass the end of the folder; 40em (640) phone.

**Phone, upright.** A phone gets pictures of its own: the real Bex window made as narrow as it goes, 640 pixels, so that
it is seen with its tabs, its buttons and all its columns. Never a piece cut out of the wide window: that reads as a
page that is broken. For the same reason both folders are as wide as the screen, 5 pixels of the frame beside the window,
and the first tab, the captions and the text of the end folder begin on the line where all other text begins. All four
pictures have one height and every caption has the room of two lines (three up to 350 pixels), so nothing below moves
when the tab changes.
`--room` is 56 pixels. The words stand over the bars. In the end folder a thin line parts the three paragraphs, and the
steps for Edge, which are for the PC, are folded under "If Edge holds the file back". Without JavaScript they are simply
there.

**Phone, on its side** (up to 63.9em wide and 31em high). Name and download stand side by side as on a wide screen, the
name smaller, so that the tabs and the head of the window are on the first screen. The window is the wide one. The page
fills the screen beside the notch (`viewport-fit=cover`), and `--side` keeps the text out of it.

## Elevation & Depth

Depth is colour and overlap. The only shadow is the icon's own (`2px 0 2px rgb(74 10 56 / .3)`) at the slope of a tab; it
parts a tab from the one it lies over.

## Shapes

The slope is the icon's own curve, a mask that grows with the text. Bars have square ends, because their end is a
measurement.

## Components

- **Folder.** Radio buttons drawn as tabs, in one row that never changes. The folders lie exactly behind each other, so
  only their tabs are seen. The open tab stands 6 pixels higher than the rest and runs into the frame without a seam. The
  others are tucked behind the frame's top edge, which cuts them. The open one is in front, the others lie left over
  right. The four pictures have one size on a wide screen, and another on a phone, so nothing below the folder moves.
- **Changing the tab.** Two tabs move, up and down only: the chosen one rises in 0.22 seconds, the one before sinks in
  0.16. The curve is `cubic-bezier(.25, 1, .5, 1)`, softer than `--ease`, which uses up 6 pixels in three frames. The
  frame's colour fades in 0.12 seconds, so that it is there before the tab has settled. Picture and caption change at once.
  Under a press a closed tab gives way by 2 pixels; where a pointer hovers it rises half-way. Only `transform` and the
  frame's colour are in transitions, so quick taps go on from where the tabs are. Keys move nothing in time, and with
  reduced motion only the colour fades.
- **Quick Look.** Words beside the picture, on a narrow screen above it. The heading breaks before "at a glance" or "with
  Quick Look", never inside them; the column of words is wide enough for that. Only Quick Look is told there: no list of other
  shortcuts. Space is the one key that is drawn.
- **Bars.** Drawn from the numbers in `index.html`, 36 pixels thick, Bex and File Explorer touching. Bright up to the
  low end of what was measured, faint up to the high end. They run once when they are first seen (on phones, each row by
  itself), in the time they stand for: the name rides on the tip (on phones it stands over the bar)
  and the number comes when the bar has ended. The button runs them again. This is the only motion that starts by
  itself. Without JavaScript, with reduced motion and in print they are simply there.
- **End folder.** The icon's three tabs in their order, plum shortest and highest. Once on the page, not more.
- **Button.** Ink with white text. One wording everywhere: "Download for Windows".
- **Send the link to my PC.** Only on touch screens under 1,024 pixels that are not Windows, because bex.exe is of no use
  there, and only where the browser can share or copy: a bold underlined line, not a second button, under the download at
  the top (where it takes the place of the Edge link) and at the end. It opens the phone's share sheet with the address
  of the page, or copies it and says "Link copied". If the browser refuses both, the address itself takes its place, as
  text that can be selected. It needs no other host.
- **Under a finger.** Buttons shrink to 97 percent in 0.16 seconds and change colour, text controls fade to 60 percent.
  The browser's own tap flash is off for them, and hover colours exist only where a pointer hovers, so that none sticks
  after a tap. What stands alone is at least 44 pixels high.

On paper the grounds go, the text is ink, the bars keep their colours and a button is an outline.

In Windows' contrast themes the tabs stand in one line with borders for colours, the open one takes the system's highlight
colour, and the bars keep their colours with an outline.

## Do's and Don'ts

### Do:

- **Do** keep a number and its condition together, in the speed section.
- **Do** say "low end" and "high end" of a range. README.md does not say what the ends are.

### Don't:

- **Don't** change a tab's colour with its state, or move a tab that was not chosen or left.
- **Don't** use coral for decoration, add a second dark section or a third folder, or make cards.
- **Don't** cut the window for a phone, or show the wide one there shrunk.
- **Don't** load anything from another address, and do not start an address with `/`.
