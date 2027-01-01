#!/usr/bin/env python3
"""Show a GTK-only or blank WebKitGTK window for Linux memory comparisons."""
import argparse
import gi

parser = argparse.ArgumentParser()
parser.add_argument("mode", choices=("gtk", "webkit"))
args = parser.parse_args()

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk

window = Gtk.Window(title="Squelch memory baseline")
window.set_default_size(1100, 800)
window.connect("destroy", Gtk.main_quit)

if args.mode == "webkit":
    gi.require_version("WebKit2", "4.1")
    from gi.repository import WebKit2

    view = WebKit2.WebView()
    view.load_html('<!doctype html><html><head><meta charset="utf-8"></head><body></body></html>', "about:blank")
    window.add(view)

window.show_all()
Gtk.main()
