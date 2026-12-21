# In-game UI

UI controls are nodes drawn over the game: menus, HUDs, health bars, score
text. They work like Godot's Control nodes. Add them from **User
Interface** in the Add Child Node dialog.

| node | what it is |
|---|---|
| Control | an empty box, to anchor other controls in |
| Panel | a colored box with rounded corners and a border |
| Label | text |
| Button | a button with text |
| ProgressBar | a bar that fills from 0 to max |
| TextureRect | an image (PNG) |
| VBoxContainer / HBoxContainer | stack the controls inside from top to bottom / left to right |
| GridContainer | a grid with a number of columns |
| MarginContainer | keeps what is inside away from its edges |
| CenterContainer | puts what is inside in its middle |

## Where a control sits

The UI is laid out on a **design screen of 1280×720**. A bigger or smaller
window scales it and keeps its shape. A window of another shape gets more
room on the sides (or top and bottom), and anchored controls follow the
edges.

Each control has **anchors** and **offsets** (Inspector → Layout):

- Anchors (left, top, right, bottom) tie each edge of the control to a point
  of its parent, from 0 (left or top) to 1 (right or bottom). The parent is
  the screen, or the control above it.
- Offsets are pixels from those points.

**Preset** sets them for you and keeps the size: Top Left, Top Right,
Center, Bottom Wide, Full Rect, and so on. For example, a score in the
top-right corner: Preset → Top Right.

Controls inside a container are placed by it. There, **Min Size** sets their
smallest size, and **Expand** makes them share the spare room in a VBox or
HBox.

## Text

Labels and Buttons show their **Text** (Inspector → Text, or `$Label.text` in a script). Text can have
several lines, and **Wrap words** breaks long text to fit a Label's width.
The built-in font is Inter: it is sharp at any size and has Turkish and
Azerbaijani letters (ç ğ ı İ ö ş ü ə). Custom .ttf/.otf fonts are coming.

## In the scene file

```
(name: "hud", kind: Control(anchor: (0, 0, 1, 1), offset: (0, 0, 0, 0))),
(name: "score", parent: "hud", kind: Label(anchor: (1, 0, 1, 0), offset: (-210, 10, -10, 50), size: 32, align: End), text: "SKOR 0"),
(name: "menu", parent: "hud", kind: VBoxContainer(anchor: (0.5, 0.5, 0.5, 0.5), offset: (-120, -100, 120, 100), separation: 12)),
(name: "play", parent: "hud/menu", kind: Button(expand: true), text: "Başla"),
(name: "hp", parent: "hud/menu", kind: ProgressBar(value: 80, max: 100, fill: (0.3, 0.8, 0.4, 1))),
```

Colors are (r, g, b) or (r, g, b, a), from 0 to 1.

## Clicks, keys and scripts

Buttons react to the mouse: they light up under the pointer and darken while
held. A Panel catches the mouse, so buttons under it are not clicked.
**Tab** (Shift+Tab backwards) moves the keyboard focus between buttons, and
the arrow keys move it once a button has the focus. **Enter** presses the
focused button. Clicking a button also gives it the focus.

Signals of a Button: `pressed` (clicked, or Enter while focused),
`button_down`, `button_up`, `mouse_entered`, `mouse_exited`,
`focus_entered`, `focus_exited`.

```
func ready():
    $Menu/Play.connect("pressed", self, "_on_play")
    $Menu/Play.grab_focus()

func _on_play():
    $Score.text = "Score: 0"
    $Health.value = 100
    $Menu.visible = false
```

| property | on | |
|---|---|---|
| `text` | Label, Button | the text (String) |
| `value`, `max_value` | ProgressBar | how full it is |
| `disabled` | Button | greyed out, can't be pressed |
| `color` | Panel, Label, Button, ProgressBar (fill), TextureRect (tint) | Color |
| `position`, `size` | any control | top-left offset and size (Vec2, design pixels) |
| `visible` | any control | hide or show it and what is inside |

Use these properties through a node (`$Score.text`, or `self.text` on the
control's own script), so your scripts can still have variables called
`text` or `value`. Methods: `grab_focus()` and `has_focus()`.

The UI works while the game runs. When the game is paused, scripts don't
run, so buttons don't react either.

## Input controls: text fields, sliders, check boxes, lists, scrolling

| Control | What it does | Signal (with the new value) | Script properties |
|---|---|---|---|
| **LineEdit** | One line of text the player types (Backspace deletes, Enter submits). | `text_changed(text)`, `text_submitted(text)` | `text`, `editable`, `secret` (shows `*`), `max_length` (0: no limit) |
| **HSlider** / **VSlider** | A knob dragged along a bar. | `value_changed(value)` | `value`, `min_value`, `max_value`, `step` (0: any value) |
| **CheckBox** | A box to tick; its text is beside it. | `toggled(on)` | `button_pressed` (or `checked`), `disabled`, `text` |
| **OptionButton** | A button that opens a list; one item per line of its text. | `item_selected(index)` | `selected` (line, from 0; -1: none), `text` (`"Low\nMedium\nHigh"`) |
| **ScrollContainer** | Stacks its children in one column, shows only what fits in its box; the mouse wheel (and its bar) scrolls. | – | `scroll_vertical` (pixels from the top) |

They take the keyboard focus like buttons (Tab), so Enter ticks a focused
CheckBox or opens a focused OptionButton. A settings menu:

```
func ready():
    $Volume.connect("value_changed", self, "_on_volume")
    $Fullscreen.connect("toggled", self, "_on_fullscreen")
    $Quality.connect("item_selected", self, "_on_quality")
func _on_volume(v):
    Audio.set_bus_volume_db("Master", linear_to_db(v / 100.0))
func _on_fullscreen(on):
    Display.set_fullscreen(on)
func _on_quality(i):
    print("quality ", $Quality.text.split("\n")[i])
```

In the scene file: `LineEdit(size: 20, max_length: 16, secret: false)`,
`HSlider(value: 50, min: 0, max: 100, step: 1)`, `CheckBox(checked: true)`,
`OptionButton(selected: 1)`, `ScrollContainer(scroll: 0)`.

## Themes

A theme (`.rtheme` file) gives the font and the default look of Panels,
Labels, Buttons and ProgressBars: colors, font size, corner radius, border.
Set it on a control in the Inspector (Theme row, **+** makes a new one in
`themes/`). It applies to that control **and every control inside it**, so
setting it once on the root control styles the whole screen. A control
lower down can use a different theme.

Double-click a `.rtheme` file (or press **Edit** in the Inspector) to edit
it. Change something on one control in the Inspector and that field becomes
the control's own: the theme no longer changes it. The Inspector lists these
own values under the Theme row; press one to use the theme's value again.

In the scene file only the own values are written:

```
(name: "menu", kind: Control(anchor: (0, 0, 1, 1), theme: "themes/menu.rtheme")),
(name: "quit", kind: Button(offset: (20, 20, 220, 70), color: (0.8, 0.2, 0.2, 1)), text: "Quit"),
```

A theme file:

```
Theme(
    font: "fonts/Roboto.rsdf",
    Panel: (color: (0.1, 0.1, 0.12, 0.9), border: (1, 1, 1, 0.2), border_width: 1, radius: 8),
    Label: (color: (1, 1, 1, 1), size: 20),
    Button: (color: (0.25, 0.4, 0.8, 1), text_color: (1, 1, 1, 1), size: 20, radius: 6),
    ProgressBar: (fill: (0.3, 0.8, 0.4, 1), back: (0, 0, 0, 0.5), radius: 4),
)
```

Missing fields keep the built-in values.

## Fonts

Drag a `.ttf` or `.otf` file onto the editor (or double-click one in the
FileSystem): the editor turns it into a `.rsdf` file next to it — a
signed-distance font atlas that stays sharp at any size. Pick the `.rsdf`
as a theme's font. The game reads only `.rsdf` files, so it needs no font
library. Letters the font lacks are shown as "?".
If the font file is missing, the game logs it once and uses the built-in
font.

The character set covers English, Turkish, Azerbaijani and most Western
European letters, digits and common symbols.

## Editing the UI in the 2D view

The 2D workspace shows the UI inside the game frame (1280×720), drawn
exactly as the game draws it — layout, themes and fonts. It is on top of
the 2D nodes, as in the game; this also works for a 3D scene's UI (switch
to 2D to edit it).

- Click a control to select it. Plain Controls and containers, which you
  can't see, are picked only when nothing else is under the mouse.
- Drag a control to move it; drag one of the eight handles of the selected
  control to resize it. Snap (or Ctrl) keeps edges on the 8-pixel grid.
- The green diamonds are the control's anchors.
- With a control selected, **Anchor to…** in the toolbar sticks it to an
  edge, a corner or the middle of its parent.
- A control inside a VBox, HBox, Grid, Margin or Center is placed by its
  container: it can be selected but not dragged.
