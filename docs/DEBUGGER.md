# Script debugger

Stop a Rail Script while the game runs, look at its variables and go on
line by line. It works everywhere a game runs:

- in the **Game tab** (inside the editor);
- in **its own window** (Play with *Play in the Game tab* off): the editor
  starts the game with `--debug 127.0.0.1:PORT` and it connects by itself;
- in an **exported game**: start it with that option, e.g.
  `MyGame.exe --debug 127.0.0.1:6007` (or set `RAIL_DEBUG=127.0.0.1:6007`).
  The Debugger tab shows the exact option (with a Copy button) and
  "● Connected: …" when a game is connected.

The editor listens on port 6007 (or the next free one) on this computer
only. Scripts are matched by their path in the project (`scripts/a.rail`),
so an exported game must come from the same project files. If the editor
closes, the game drops its breakpoints and runs on.

## Breakpoints

In the Script workspace, **click a line number**: a red ● marks a
breakpoint. Click it again to remove it. The Debugger tab (bottom panel)
lists them all (click one to jump there, ✕ removes it, *Clear All*).

When a script reaches a line with a breakpoint, the game stops: the editor
opens the script at that line (▶ and a yellow band) and shows the Debugger
tab.

## While stopped

| Button | Key | What it does |
|---|---|---|
| Continue | F5 | Run on until the next breakpoint (and go back to the Game tab). |
| Step Over | F10 | Run this line; stop at the next line of this function. |
| Step Into | F11 | Stop at the next line run, inside a function this line calls. |
| Step Out | Shift+F11 | Run until this function returns; stop in its caller. |

The Debugger tab shows the **call stack** (innermost at the top; click a
call to see its line), the **variables** of the stopped function
(parameters and `var`s inside it) and the **script's own variables**.
Stop (F8) ends the game and the pause.

While a script is stopped the whole game waits: no other script, physics,
animation or particle step runs. Other scripts that came after it in the
same frame have already run that frame.

Variable initial values (`var x := ...` at the top of a script) do not stop
at breakpoints.
