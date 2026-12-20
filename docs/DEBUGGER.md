# Script debugger

Stop a Rail Script while the game runs, look at its variables and go on
line by line. It works for the game in the **Game tab** (Play with *Play in
the Game tab* on, the default), which runs inside the editor; a game in its
own window is not debugged.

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
