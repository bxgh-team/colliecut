"""Regenerate the Finder template with ds-store==1.3.4. Packaging only copies it."""

from pathlib import Path

from ds_store import DSStore


with DSStore.open(str(Path(__file__).with_suffix(".dsstore")), "w+") as layout:
    root = layout["."]
    root["vSrn"] = ("long", 1)
    root["icvl"] = ("type", b"icnv")
    root["bwsp"] = {
        "WindowBounds": "{{180, 160}, {600, 300}}",
        "ShowToolbar": False,
        "ShowSidebar": False,
        "ContainerShowSidebar": False,
        "ShowStatusBar": False,
        "ShowPathbar": False,
        "ShowTabView": False,
        "PreviewPaneVisibility": False,
    }
    root["icvp"] = {
        "viewOptionsVersion": 1,
        "arrangeBy": "none",
        "backgroundType": 0,
        "iconSize": 112.0,
        "gridSpacing": 100.0,
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
        "labelOnBottom": True,
        "textSize": 14.0,
        "showIconPreview": True,
        "showItemInfo": False,
    }
    layout["CollieCut.app"]["Iloc"] = (150, 128)
    layout["Applications"]["Iloc"] = (450, 128)
