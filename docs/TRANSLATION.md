# Translation (more than one language)

1. Make a folder `translations` in the project and put one or more `.csv`
   files in it (any spreadsheet can save CSV):

   ```
   key,en,tr
   MENU_PLAY,Play,Oyna
   MENU_QUIT,Quit,Çıkış
   GREETING,"Hello, friend!","Merhaba, dostum!"
   ```

   The first line names the languages (codes such as `en`, `tr`, `de`).
   Every other line is a key and its text in each language. Use quotes
   when a text has a comma; `""` inside quotes is a quote; `\n` is a new
   line. `;` also works as the separator. Lines starting with `#` are
   skipped. More files add keys (and languages); a later file replaces a
   key an earlier one had. Save the files as UTF-8.

2. Write the **key** as the text of a Label, Button (any Control) or
   Label3D: `MENU_PLAY`. When the game runs it shows "Play" or "Oyna".
   The editor shows the key, so you can see which one it is.

3. In scripts: `$Title.text = tr("MENU_PLAY")`, or `tr("GREETING") + " " + name`.
   A key that is not in the files comes back as it is.

4. Change the language while the game runs: `Game.set_locale("tr")`
   (returns false when there is no such column). Every Label and Button
   that shows a key changes at once. `Game.get_locale()` is the current
   code, `Game.get_locales()` lists them (for a language menu).

**Project Settings > Language** picks the language the game starts in
(`locale: "tr"` in project.rail); empty means the first column. A text
missing in the chosen language falls back to the first language that has
it.

Not translated by themselves: the items of an OptionButton (one per line)
and texts a script sets (use `tr()` there).
