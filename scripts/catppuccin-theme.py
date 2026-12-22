"""Writes crates/app/assets/themes/catppuccin.json, a gpui-component theme set
with the four Catppuccin flavours (palettes from github.com/catppuccin/palette,
MIT, see crates/app/assets/themes/NOTICE.md), and rustnotes.json, RustNotes'
own gray and rust-orange themes laid out on the same palette names.

    python scripts/catppuccin-theme.py
"""

import json
import pathlib

NAMES = ("rosewater flamingo pink mauve red maroon peach yellow green teal sky "
         "sapphire blue lavender text subtext1 subtext0 overlay2 overlay1 overlay0 "
         "surface2 surface1 surface0 base mantle crust").split()

FLAVOURS = {
    "Latte": ("light", "dc8a78 dd7878 ea76cb 8839ef d20f39 e64553 fe640b df8e1d 40a02b 179299 04a5e5 209fb5 1e66f5 7287fd 4c4f69 5c5f77 6c6f85 7c7f93 8c8fa1 9ca0b0 acb0be bcc0cc ccd0da eff1f5 e6e9ef dce0e8"),
    "Frappé": ("dark", "f2d5cf eebebe f4b8e4 ca9ee6 e78284 ea999c ef9f76 e5c890 a6d189 81c8be 99d1db 85c1dc 8caaee babbf1 c6d0f5 b5bfe2 a5adce 949cbb 838ba7 737994 626880 51576d 414559 303446 292c3c 232634"),
    "Macchiato": ("dark", "f4dbd6 f0c6c6 f5bde6 c6a0f6 ed8796 ee99a0 f5a97f eed49f a6da95 8bd5ca 91d7e3 7dc4e4 8aadf4 b7bdf8 cad3f5 b8c0e0 a5adcb 939ab7 8087a2 6e738d 5b6078 494d64 363a4f 24273a 1e2030 181926"),
    "Mocha": ("dark", "f5e0dc f2cdcd f5c2e7 cba6f7 f38ba8 eba0ac fab387 f9e2af a6e3a1 94e2d5 89dceb 74c7ec 89b4fa b4befe cdd6f4 bac2de a6adc8 9399b2 7f849c 6c7086 585b70 45475a 313244 1e1e2e 181825 11111b"),
}


# RustNotes: neutral grays, rust orange as the accent (the "mauve" slot) and
# for links and the caret.
RUSTNOTES = {
    "Dark": ("dark", "f0a37f e8907a e88aa8 de6a3a e5534b ec7a6f f0945a e6c07b 8fbf6f 6fbfae 7cc3d9 f0a77d e8915f de6a3a dadada b8b8b8 9e9e9e 828282 6e6e6e 5a5a5a 444444 363636 2a2a2a 1e1e1e 181818 121212"),
    "Light": ("light", "b7410e c0583a b8487a b7410e c62f2f c0473a c2551b a77a12 4f8a2f 2f8a7a 2a86a8 a8461a b04a17 b7410e 262626 474747 5c5c5c 737373 8a8a8a a0a0a0 bdbdbd cccccc dcdcdc f5f5f5 ebebeb e0e0e0"),
}


def theme(name, mode, hexes, family="Catppuccin"):
    p = {n: "#" + h for n, h in zip(NAMES, hexes.split())}
    on = p["base"] if mode == "light" else p["crust"]  # text on an accent colour
    accent = p["mauve"]
    clear = "#00000000"
    colors = {
        "background": p["base"], "foreground": p["text"],
        "border": p["surface0"], "input.border": p["surface1"], "ring": p["lavender"],
        "caret": p["rosewater"], "selection.background": p["overlay2"] + "40",
        "accent.background": p["surface0"], "accent.foreground": p["text"],
        "accordion.background": p["base"],
        "muted.background": p["surface0"], "muted.foreground": p["subtext0"],
        "primary.background": accent, "primary.foreground": on,
        "primary.hover.background": accent + "e6", "primary.active.background": accent + "cc",
        "secondary.background": p["surface0"], "secondary.foreground": p["text"],
        "secondary.hover.background": p["surface1"], "secondary.active.background": p["surface2"],
        "popover.background": p["mantle"], "popover.foreground": p["text"],
        "list.background": p["base"], "list.active.background": accent + "33",
        "list.active.border": accent, "list.even.background": p["mantle"] + "66",
        "list.head.background": p["mantle"], "list.hover.background": p["surface0"],
        "list.highlight.foreground": accent,
        "sidebar.background": p["mantle"], "sidebar.foreground": p["text"],
        "sidebar.border": p["surface0"], "sidebar.accent.background": p["surface0"],
        "sidebar.accent.foreground": p["text"], "sidebar.primary.background": accent,
        "sidebar.primary.foreground": on,
        "tab_bar.background": p["mantle"], "tab_bar.segmented.background": p["mantle"],
        "tab.background": clear, "tab.foreground": p["subtext0"],
        "tab.active.background": p["base"], "tab.active.foreground": p["text"],
        "title_bar.background": p["crust"], "title_bar.border": p["surface0"],
        "status_bar.background": p["mantle"], "status_bar.border": p["surface0"],
        "window.border": p["surface0"], "overlay": p["crust"] + "99",
        "table.background": p["base"], "table.head.background": p["mantle"],
        "table.head.foreground": p["subtext0"], "table.row.border": p["surface0"],
        "table.hover.background": p["surface0"], "table.even.background": p["mantle"] + "66",
        "table.active.background": accent + "33", "table.active.border": accent,
        "scrollbar.background": clear, "scrollbar.thumb.background": p["overlay0"] + "99",
        "scrollbar.thumb.hover.background": p["overlay1"],
        "link": p["blue"], "link.hover": p["sapphire"], "link.active": p["lavender"],
        "danger.background": p["red"], "danger.foreground": on,
        "info.background": p["sky"], "info.foreground": on,
        "success.background": p["green"], "success.foreground": on,
        "warning.background": p["yellow"], "warning.foreground": on,
        "base.red": p["red"], "base.red.light": p["maroon"],
        "base.green": p["green"], "base.green.light": p["teal"],
        "base.blue": p["blue"], "base.blue.light": p["sapphire"],
        "base.yellow": p["yellow"], "base.yellow.light": p["peach"],
        "base.magenta": p["mauve"], "base.magenta.light": p["pink"],
        "base.cyan": p["sky"], "base.cyan.light": p["teal"],
        "chart.1": p["blue"], "chart.2": p["mauve"], "chart.3": p["green"],
        "chart.4": p["peach"], "chart.5": p["pink"], "chart.grid": p["surface0"],
        "chart.bullish": p["green"], "chart.bearish": p["red"],
        "drag.border": accent, "drop_target.background": accent + "19",
        "description_list.label.background": p["mantle"],
        "description_list.label.foreground": p["subtext1"],
        "group_box.background": p["mantle"], "group_box.foreground": p["text"],
        "progress.bar.background": accent, "skeleton.background": p["surface0"],
        "slider.background": accent, "slider.thumb.background": p["base"],
        "switch.background": p["surface1"],
    }
    c = lambda n, **k: {"color": p[n], **k}
    syntax = {
        "attribute": c("yellow"), "boolean": c("peach"),
        "comment": c("overlay2", font_style="italic"), "comment.doc": c("overlay2"),
        "constant": c("peach"), "constructor": c("sapphire"), "embedded": c("text"),
        "emphasis": {"font_style": "italic"}, "emphasis.strong": {"font_weight": 700},
        "enum": c("yellow"), "function": c("blue"), "keyword": c("mauve"),
        "label": c("sapphire"), "link_text": c("blue", font_style="normal"),
        "link_uri": c("lavender", font_style="italic"), "number": c("peach"),
        "operator": c("sky"), "property": c("lavender"), "punctuation": c("overlay2"),
        "punctuation.bracket": c("overlay2"), "punctuation.delimiter": c("overlay2"),
        "punctuation.list_marker": c("teal"), "punctuation.special": c("sky"),
        "string": c("green"), "string.escape": c("pink"), "string.regex": c("pink"),
        "string.special": c("pink"), "string.special.symbol": c("flamingo"),
        "tag": c("mauve"), "tag.doctype": c("mauve"), "text.code.span": c("green"),
        "text.literal": c("green"), "title": c("red", font_weight=700),
        "type": c("yellow"), "variable": c("text"), "variable.special": c("red"),
        "variant": c("teal"),
    }
    highlight = {
        "editor.background": p["base"], "editor.foreground": p["text"],
        "editor.active_line.background": p["surface0"] + "80",
        "editor.line_number": p["overlay1"], "editor.active_line_number": p["lavender"],
        "editor.invisible": p["overlay0"] + "66",
        "conflict": p["peach"], "created": p["green"], "created.background": p["green"] + "26",
        "deleted": p["red"], "deleted.background": p["red"] + "26",
        "error.background": p["red"] + "26", "error.border": p["red"],
        "hidden": p["overlay0"], "hint": p["overlay2"], "hint.background": p["surface0"],
        "hint.border": p["surface1"], "info.background": p["blue"] + "26",
        "info.border": p["blue"], "modified": p["yellow"],
        "modified.background": p["yellow"] + "26", "predictive": p["overlay0"],
        "success.background": p["green"] + "26", "warning.background": p["yellow"] + "26",
        "warning.border": p["yellow"], "syntax": syntax,
    }
    return {"name": f"{family} {name}", "mode": mode, "colors": colors, "highlight": highlight}


themes = [theme(n, m, h) for n, (m, h) in FLAVOURS.items()]
out = pathlib.Path(__file__).resolve().parent.parent / "crates/app/assets/themes/catppuccin.json"
data = {"name": "Catppuccin", "author": "Catppuccin (palettes, MIT)",
        "url": "https://github.com/catppuccin/catppuccin", "themes": themes}
out.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
print(out)

themes = [theme(n, m, h, "RustNotes") for n, (m, h) in RUSTNOTES.items()]
out = out.with_name("rustnotes.json")
data = {"name": "RustNotes", "author": "RustNotes (MIT)", "themes": themes}
out.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
print(out)
