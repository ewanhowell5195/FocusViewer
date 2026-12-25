# FocusViewer

A fast, lightweight model viewer for Windows, with Explorer thumbnails and a preview pane!

## Install

1. Download `focusviewer.exe` from the [latest release](../../releases/latest)
2. Run it, pick what FocusViewer should handle, and press Install in the General tab

FocusViewer needs Windows 10 or 11 on an x64 PC. The exe is not signed, so Windows may warn you before it runs. Press More info, then Run anyway.

FocusViewer installs to `%LOCALAPPDATA%\Programs\FocusViewer`. For each format you can choose:

- **Thumbnails**: Explorer thumbnails, and the preview pane
- **Opening**: double clicking the file opens it in FocusViewer, for models only

You can also add Preview with FocusViewer to the right click menu, in the classic menu, the Windows 11 menu, or both. The first time you add it to the Windows 11 menu, it asks for admin approval.

FocusViewer updates itself. When you open a model, it checks for a new release at most once a day. If there is one, it shows what has changed since your version and asks before installing it in the background, and the new version starts the next time you open FocusViewer. Remind me later asks again after 24 hours, and Ignore this update does not ask again until a newer release is out. To turn this off, run the installer again and untick Check for new versions automatically. To check straight away, press Check for updates in the settings.

Explorer keeps the thumbnails it has already made. FocusViewer offers to clear them after it installs or updates, and you can also clear Thumbnails in Disk Cleanup.

### Updating and changing settings

Run the new `focusviewer.exe` and press Update in the General tab. The title bar shows which version you are running, and it warns you if a newer one is already installed. To change what FocusViewer handles, run it again, or press `Ctrl+,` in the viewer.

### Uninstalling

Uninstall FocusViewer from the Windows settings, or run `focusviewer.exe` and press Uninstall. Whatever made your thumbnails before gets put back.

## Formats

| Extension | Description |
|---|---|
| `.glb` | glTF model, binary |
| `.gltf` | glTF model |
| `.fbx` | Autodesk FBX model |
| `.obj` | Wavefront OBJ model |
| `.mtl` | OBJ materials, shown as one cube per material |
| `.stl` | STL model, usually for 3D printing |
| `.ply` | Stanford PLY model or point cloud |
| `.dae` | COLLADA model |
| `.3mf` | 3D Manufacturing Format model |
| `.3ds` | 3D Studio model |
| `.off` | Object File Format model |
| `.usd` | Pixar USD scene |
| `.usda` | Pixar USD scene, text |
| `.usdc` | Pixar USD scene, binary |
| `.usdz` | Pixar USD package, used for Apple AR |
| `.vox` | MagicaVoxel model |
| `.bbmodel` | Blockbench project |
| `.json` | Minecraft Java model, blockstate or item definition, or Bedrock geometry |
| `.jem` | OptiFine entity model |
| `.jpm` | OptiFine entity part |

Skins and animations work in glTF, FBX, COLLADA and USD.

Minecraft files load their parents and textures from the resource pack they are in. Java models can use the OBJ, composite and separate transforms loaders from Forge, NeoForge and Porting Lib. Java model thumbnails look like they do in the inventory. A Bedrock file with several models shows them in a row.

Other JSON files open as formatted text and keep their normal icon.

### Images

FocusViewer also makes thumbnails and previews for `.png`, `.gif`, `.bmp`, `.webp` and `.tga` images. Images smaller than the thumbnail are scaled up to fill it, with crisp pixels. Larger images look the same as they do without FocusViewer.

Animated `.png`, `.gif` and `.webp` images play in the preview pane, and so do Minecraft textures with a `.png.mcmeta` animation file.

Thumbnails of animated Minecraft textures only show the first frame. To show the whole strip, untick Only show the first frame in thumbnails in the settings.

## Controls

| Input | Action |
|---|---|
| Left drag, or Shift or Ctrl + right drag | Rotate |
| Right drag, or Shift or Ctrl + left drag | Pan |
| Scroll, or middle drag | Zoom |
| Double click | Centre on that point |
| Right click | Menu |
| `R` | Reset view |
| `Space` | Play or pause the animation |
| `N` | Next animation |
| `G` | Floor shadow |
| `W` | Wireframe: front only, see through, lines only, off |
| `F` | Invert faces, so single sided faces show from the back instead |
| `M` | Show the model's materials as a grid of cubes |
| `[` and `]` | Narrower or wider FOV, down to orthographic |
| `B` | Light or dark background |
| `I` | Details |
| `Ctrl+C` | Copy image |

To hide a material, untick it under Materials in the right click menu. It stays hidden when you move to another model with a material of the same name.

These only work in the window, not in the preview pane:

| Input | Action |
|---|---|
| `Ctrl+O`, or drop a file | Open a model |
| `Left` and `Right` | Previous or next model in the folder |
| `F5` | Reload |
| `F11` or `Alt+Enter` | Full screen |
| `Ctrl+,` | Settings |
| `Esc` | Leave full screen, or close |

The window reloads the model by itself when the model or any file it uses changes on disk.

## Building

The libraries have to be built before the program, so they can be bundled into it:

```
cargo build --release -p focusviewer-shell -p focusviewer-menu
cargo build --release -p focusviewer-app --features bundle
```

This makes `target\release\focusviewer.exe`. Without `--features bundle`, the exe needs `focusviewer_shell.dll`, `focusviewer_menu.dll` and the WinUI runtime files next to it to install, which the build puts in `target\release`.

The build downloads the Windows App SDK packages from NuGet into `target\winappsdk`, and needs the Windows SDK installed for `makepri.exe`.

## License

[MPL-2.0](LICENSE)
