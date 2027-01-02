#!/bin/sh
# Adds Ben's Photo Culler to the menu of applications, from where it is now. Run it
# again after moving the folder.
set -eu
folder=$(cd "$(dirname "$0")" && pwd)
menu=${XDG_DATA_HOME:-$HOME/.local/share}/applications
case $folder in
*[\"\`\$\\%]*)
    echo "The path of this folder has a character that menus cannot hold: $folder" >&2
    exit 1
    ;;
esac
mkdir -p "$menu"
cat >"$menu/app.benphotoculler.desktop" <<END
[Desktop Entry]
Type=Application
Name=Ben's Photo Culler
Comment=Choose the best photos of a shoot
Exec="$folder/culler-app"
Icon=$folder/icon.svg
StartupWMClass=app.benphotoculler
Categories=Graphics;Photography;
Terminal=false
END
echo "Added: $menu/app.benphotoculler.desktop"
