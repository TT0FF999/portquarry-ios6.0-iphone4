# BuzzBee

BuzzBee is a small game included with PortQuarry. Tap the screen to make the bee fly up through gaps between honeycomb columns. The game ends when the bee hits a column or the ground. The project created the name, gameplay, artwork, and code, so the game can ship with the app.

On iOS, BuzzBee appears on the second page of the guest Home Screen. It also appears under `Your apps` in the PortQuarry settings, where it is a permanent entry.

## Build

```sh
games/buzzbee/build.sh build/BuzzBee.ipa
```

The build produces an unencrypted armv7 app for iOS 6. The original iOS 6 guest runs it the same way it runs an imported game. The iOS packaging step builds it automatically. To build it separately, use `rustc`, the zlib library bundled with macOS, and `clang` and `ld` from the Xcode command-line tools.

| File | Purpose |
| --- | --- |
| `BuzzBee.m` | Gameplay, physics, collision detection, scoring, and rendering. It uses one OpenGL ES 1.1 draw call per frame and stores all artwork in a single texture atlas. |
| `art.rs` | Generates the pixel art in code, including the bee, wings, honeycomb columns, wax caps, grass, hills, clouds, and a 5 × 7 bitmap font. It writes the texture atlas, icon, and launch image. |
| `ios6.h` | Handwritten declarations of the iOS 6 interfaces the game calls. |
| `stubs/*.tbd` | Text-based stubs that list the firmware symbols used at link time. The guest's original dyld resolves them against the firmware at runtime. |
| `Info.plist` | App metadata with a minimum OS version of iOS 6.0. |

The build uses `clang` with the `armv7-apple-ios6.0` target and links with the system `ld`. It needs only the command-line tools and the declarations and stubs in this directory.

- The build emits ARM instructions because the linker writes the entry point and Objective-C method addresses without the Thumb bit for this legacy target. The guest reads those addresses as ARM code.
- The game renders at 320 × 480 points. PortQuarry doubles that resolution to keep the pixel art sharp.

## Autoplay

Set the guest environment variable `BUZZBEE_AUTOPLAY=1` to make the bee aim at the lower half of each gap. The game logs `BuzzBee: score N` each time it passes a column.

- `make rust-buzzbee-smoke FIRMWARE_ROOT=…` flies past ten columns, then checks touch input, rendering, and the Game Over screen. Results go to `build/rust-buzzbee/`.
- The `buzzbee` device test uses `PQ_AUTORUN=buzzbee PQ_AUTOPLAY=buzzbee` to launch the game by itself, then checks for at least 30 frames per second and a score of 5.

The game stores the high score in its own `NSUserDefaults`.
