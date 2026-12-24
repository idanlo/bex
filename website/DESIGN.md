---
name: Bex landing page
description: The real window inside the app icon, drawn at the size of the page.
colors:
  ground: "#f9f2f6"
  ink: "#35082a"
  ink-soft: "#6d4463"
  plum: "#9e3180"
  rose: "#d03772"
  coral: "#ff7b63"
typography:
  display: { fontFamily: "Bex Page Sans", fontStretch: "125%", fontWeight: 650, letterSpacing: "-0.045em" }
  headline: { fontFamily: "Bex Page Sans", fontStretch: "112%", fontWeight: 600, letterSpacing: "-0.025em" }
  body: { fontFamily: "Bex Page Sans", fontStretch: "100%", fontWeight: 400, fontSize: "17px", lineHeight: 1.6 }
rounded: { window: "8px", button: "12px", folder: "18px" }
---

# Design

## Overview

The icon is three stacked folder tabs. The page draws that stack once, 1,300 pixels wide, and the real Bex window lies in
the front folder. Everything else is type on a quiet ground. One light form: the pictures are of a light window, and the
people who come sit at an office PC.

## Colours

All from `assets/icon.svg`. **Coral means "in front":** the open tab and Bex's bars, nothing else. Rose is one step behind
it and plum two; they also serve the focus ring and the pressed and hovered button. Ink is the icon's shadow (`#4A0A38`)
made darker; it is the text, the button, and the ground of the one dark section, which belongs to speed. Ground is a white
with a little plum in it.

## Typography

One family, two widths. Wide for the name and headings, because the window is wide; normal width for text. It is Mona Sans,
subsetted and renamed (see README.md).

## Layout

Everything is aligned to the left and right edges of the window, 1,300 pixels at most, so that the picture inside the folder
is shown at its own 1,280. On phones the pictures are cropped (520 of 1,280 pixels), not shrunk until nobody can read them.

## Components

- **Folder.** Radio buttons drawn as tabs. The slope is the icon's own curve. A tab's depth is its distance from the open
  one; each step back is a step up (12 pixels, 8 on phones).
- **Bars.** Drawn from the numbers in `index.html`. Full colour up to the fastest run, faint up to the slowest. The button
  plays them in the time they stand for.

## Do and do not

- Do keep a number and its condition together, in the speed section.
- Do not use coral for decoration, add a second dark section, or make cards.
- Do not load anything from another address, and do not start an address with `/`.
