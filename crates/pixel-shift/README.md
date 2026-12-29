# Pixel-shift merge

`fujimod-pixel-shift` merges sets of pixel-shifted RAFs into one linear DNG
with twice the width and height. A pixel-shift set is a series of photos of a
still scene from a tripod, taken by a camera that moves its sensor by half a
pixel or more between photos. The program solves for the picture that explains
every photosite of every photo. It also puts focus stacks together: several
sets of the same scene, each with the focus a little further away, become one
picture that is sharp everywhere.

It was written for X-T4 sets of 20 or 8 photos.

![Three places of a taken-apart camera, in one photo and in the merge of 20](docs/pixel-shift.webp)

One photo and the merge of 20 at the same focus, both enlarged to twice the size
of the merge's pixels. Most of the lens's color fringes are gone, and the wavy
pattern the single photo's conversion makes of fine texture gives way to the
texture itself.

![The whole scene, and two places of it in one merge and in the focus stack](docs/focus-stack.webp)

The focus stack of 11 such merges (220 photos) with two places at full size, 700 x
500 of its 12480 x 8320 pixels. X-T4, XF50mmF2 at f/4; every picture went through the
same RAW converter.

## Download

The program for Mac, Windows and Linux is in
[the releases called "Pixel Shift for computers"](https://github.com/openfugaku/openfugaku-tools/releases?q=%22Pixel+Shift+for+computers%22&expanded=true).
README.txt in each says how to open it the first time (it isn't signed, so the
computer warns) and how to merge without a terminal.

## Use

```sh
cargo run --release -p fujimod-pixel-shift -- PHOTOS_DIR
cargo run --release -p fujimod-pixel-shift -- PHOTOS_DIR --list
cargo run --release -p fujimod-pixel-shift -- solve --out OUT.dng REF.RAF OTHER.RAF ...
```

Give it a folder, single files, or a card in a reader. The program (called
`pixel-shift` once it is built) looks for sets, says what is wrong with an
incomplete one, and writes one DNG per set, named after the day and the first
shifted photo. Without arguments it asks for the photos, and the pictures go to a
folder `Pixel Shift` next to them, or to the default below if they are on a card.
`--help` lists the options; the most useful ones:

| Option                  | What it does                                                               |
| ----------------------- | -------------------------------------------------------------------------- |
| `--out DIR`             | where the pictures go (default: `Pictures/Pixel Shift` in the home folder) |
| `--list`, `--dry-run`   | only show the sets; or also what would be made and how much space it takes |
| `--jpeg`                | also a JPEG in full size, without the lens corrections                     |
| `--partial`             | also merge incomplete sets of at least 6 photos                            |
| `--stack`, `--no-stack` | put all sets together as one focus stack; or never                         |
| `--threads N`           | processor cores to use (default: all but one)                              |

It never overwrites or deletes a file, always leaves 5 GB of the disk free, and
doesn't use the network. A picture that exists already is not made again.
Until a file is complete it is hidden and has the computer's name and the
process number in its name. Ctrl-C removes it, also with `solve`. What a killed
run left in a folder is removed the next time the same computer merges sets
into it (`solve` doesn't look for such files). Other computers can write to the
same folder meanwhile, as long as their names differ before the first dot.

A focus stack's DNG has the time, the color and the lens data of the position in
the middle; its description names the whole stack.

`pixel-shift solve` runs one merge with every option of the solver at hand; the
first photo is the reference. `--region X,Y,W,H` makes only a part, `--report`
writes down everything that was measured, and `--recompress OLD.dng NEW.dng`
compresses an uncompressed DNG of this program again. It doesn't overwrite
files either: if an output is there already, or doesn't end in .dng, it stops
before any work. `solve --help` lists the rest.

## This merge or multishot's?

`fujimod-multishot` also merges shifted photos (`merge`, `pixelshift`). The two
answer different questions:

|              | multishot's resolution merge                       | this crate                                                       |
| ------------ | -------------------------------------------------- | ---------------------------------------------------------------- |
| Photos       | handheld bursts, any number; things may move       | a still scene from a tripod, sensor moved in a known pattern     |
| Method       | puts every sample on a finer grid with a kernel    | solves for the picture that explains all samples                 |
| Movement     | a weight per photo and place leaves out what moved | light that changed is evened out; things that moved are not      |
| Sharpness    | the kernel and the photosite's size blur           | the blur of the photosite and a small lens blur are taken out    |
| Lens         | not looked at                                      | color fringes and the blur of red and blue are measured, removed |
| Sensor       | clipped sites are left out                         | also faulty photosites and the grid of uneven ones               |
| Time, memory | seconds to minutes; strips, no photo is held whole | minutes; all photos in memory (2.5 GB for 20)                    |

Use multishot for anything handheld, for things that move, and for exposure
brackets. Use this for sets from a tripod where the finest detail counts.

RAF reading, the X-Trans layout, TIFF, lossless JPEG, and reading and writing
DNGs are multishot's.

## How the merge works

1. **Read** the photos (`frames.rs`), leave out hot and dead photosites and the
   green ones of the X-T4 that record fine detail differently, and even out the
   places of the color pattern ("The grid" below).
2. **Register** (`register.rs`): coarse shifts first, then one affine map per
   photo, by Gauss-Newton against the solved picture itself on 40 tiles, in
   three rounds. Commanded positions are only used to recognize a set: what
   counts is measured.
3. **Even out** places where the light changed during the set (`unsteady.rs`)
   and leave out faulty photosites ("Faulty photosites" below).
4. **Color fringes** (`fringes.rs`) and **the blur of red and blue**
   (`blur.rs`) are measured on about 70 tiles. A red or blue photosite then
   reads the picture where its color really came from, so nothing is resampled.
5. **Noise and smoothness** per color come from photosites that are left out of
   a trial solve (`auto.rs`).
6. **Solve** (`solver.rs`, `tile.rs`): in tiles, each color by itself, least
   squares with noise weights plus a penalty on squared second differences, by
   conjugate gradients. The picture is solved in units of the detail to expect
   (brightness times the fine contrast around), so one penalty fits bright,
   dark, sharp and soft parts.
7. **Clipped photosites** pull the picture up where it is below white and
   otherwise hardly count.
8. **Write** the DNG tile by tile (`merge.rs`, `job.rs`).

### Registration and multishot's alignment

Multishot's alignment could do the first step of the registration, the coarse
shifts. The second step stays either way: it compares each photo with the
picture being solved, which multishot doesn't have. Both starts, measured on
four real sets of 20 photos:

|                              | Coarse shifts     | Multishot's alignment |
| ---------------------------- | ----------------- | --------------------- |
| First round moves a photo by | 0.08 to 0.13 px   | 0.04 to 0.06 px       |
| Last round moves a photo by  | 0.003 to 0.004 px | 0.001 to 0.002 px     |

The final positions differ by at most 0.004 px and the pictures by 0.004 to 0.05
of a photosite's noise (rms). Multishot's start is the better one by itself. But
1 to 5 photosites per set, right at the limit of what counts as faulty, are
judged the other way, and in one set a faulty one then stayed in and left a few
green dots. So the coarse shifts stay for now.

### Faulty photosites

A photosite that reads wrong leaves a small colored cross in the shape of the
shifts. Once the photos are registered, it is known which other photosites of
the same color saw nearly the same place. The nearest twelve say what this one
should have read. If its errors over all photos fit a wrong factor plus an
offset, clearly and by enough, it is left out. A faulty photosite makes its good
neighbors look faulty, so each is judged again without the neighbors that count
most.

In four real sets this left out 900 to 7,600 photosites. 79 to 88 % of them
were also suspicious in another set of the same camera (chance: under 1 %). The
same search on photosites that were mixed up on purpose found 3 to 11.

### The grid

Photosites of one color are not equally sensitive: a green one between a red
and a blue one reads up to 0.9 % more than the average. In plain areas that
shows as a fine grid. Before the registration, `places.rs` measures the
differences on the smooth parts of all photos, by the place in a square of
12 x 12 photosites and by the color of the light, and takes them out of the RAW
values. What isn't certain isn't used. In plain areas of the real sets the grid
fell from 0.1 to 0.5 % of the brightness to 0.02 to 0.15 %.

### Places that changed during the set

If a reflection moves or a light changes during the set, the photos disagree
about the brightness of a place, and each saw other points of it. A solve takes
that for the finest detail: regular colored dots. So blocks of photosites are
compared between the photos; where they scatter by more than noise and fine
detail explain, each photo's difference is taken out, smoothly from block to
block. The picture then has the mean of the light the photos saw. A line that
begins with "look at:" names the largest such place. Things that moved are not
removed.

### Color fringes and blur

Away from the middle of the frame a lens puts blue further out than green and
red further in, and it blurs the three differently. Both follow a law of a few
numbers over the radius, fitted to windows with gray detail (colored detail
misleads). The RAF's own values only decide when there is hardly any detail.
Red and blue become as sharp as green, not sharper; no detail is lifted by more
than three times, and a difference counts less the less certain it is.

On the edges of a real test scene, red and blue were up to 2.6 px off before.
After the correction of the shift 0.4 px were left, and 0.2 px with the
correction of the blur.

### Sets with a changing exposure

When exposure time or ISO differ between the photos, each photo gets its own
noise, white level and black level, and its measured brightness factor. White
level, color and EXIF of the DNG are those of the first photo. The program
merges such a set if its brightest photo is at most 1.6 times as bright as the
darkest and the aperture is the same.

## Focus stacks

At least three sets that follow each other, with the lens on manual focus and
the focus going away from the camera in even steps, are recognized as a stack.
`--stack` puts any 2 to 30 sets together. The positions are merged one by one
and then put together (`src/stack/`):

1. **Noise** at every brightness, so that all decisions are made on values
   where it is even.
2. **Lining up**: every picture against the next three, one similarity each,
   because the size of the picture changes with the focus.
3. **Depth map**: the position with the most fine detail around each pixel;
   unsure places are filled from around them.
4. **Putting together**: a Laplacian pyramid, steered by detail and depth map.
   Bright points out of focus and light spilled over dark places have rules of
   their own.

Where a position doesn't reach the edge of the frame, the next one towards the
middle goes on. The result has size, time and EXIF of the position in the
middle.

## Brightness

The DNG holds linear camera RGB, 16 bits per sample, white at 65535, in
lossless JPEG tiles; every tile is decoded again and compared before it is
written. The camera exposes a RAF darker than it shows the photo, by an amount
that depends on the dynamic range setting. The DNG carries that as a baseline
exposure (0.1, 1.1 or 2.1 stops for 100, 200 and 400 %), so that it looks as
bright as the RAF in programs that know the tag. The 0.62 stops between the
RAF's own number and this one come from one comparison by eye.

The camera's corrections for distortion and vignetting are in the DNG as
instructions (opcodes) for the program that opens it. macOS and Lightroom follow
them, LibRaw doesn't. EXIF comes from the first photo. `solve` leaves out names,
serial numbers and places; the program that finds sets takes them over.

## Messages

- "Not taken": a series that is almost a set, with the reason: a photo is
  missing, the sensor didn't move, the tripod was bumped, the exposure changed.
- "Careful": the set is merged, but something about it isn't as it should be.
- "Look at": a place in the finished picture that deserves a look.
- "may be a focus stack": two sets, or uneven steps. Name only its photos and
  add `--stack`.

## Measured

Four real sets of 20 photos (4 threads on an M1 Pro):

- 4.5 to 6 minutes per set with other programs running, about 18 minutes of
  processor time, 2 GB of memory; 12480 x 8320 pixels, 270 to 345 MB.
- A focus stack of 11 positions: 5 minutes besides the merges, 1.8 GB of memory,
  8 GB of scratch files.
- Photos that were kept out of a merge are predicted within 0.3 % as well with
  and without the correction of color fringes: it moves color, it doesn't
  invent detail.

In made-up scenes with a known answer (`tests/synthetic`) the solved picture is
closer to the truth than a kernel merge of the same photos. The registration is
right within a few hundredths of a pixel.

## Limits

- Only X-T4 RAFs are taken by the program that finds sets; colors, noise and
  the step pattern are that camera's. Lossy compressed RAFs are refused.
- Nothing is done about things that move. Leaves, water and people show double.
- At the edges, colored detail gets the correction of gray detail, which can be
  a pixel off in the corners.
- The blur of red and blue is one law for the frame; a subject with depth has
  another blur in every depth.
- A few colored dots can stay in the finest glitter, where the photos can't say
  what a photosite should have read.
- The distance and lens position that tell focus stacks apart are read at
  offsets inside the RAF that were found by comparing photos. If they aren't
  there, use `--stack`.

## Tests

```sh
cargo test --release -p fujimod-pixel-shift
```

All tests use made-up photos. Without optimization the solver is about 30 times
slower, so a build with debug assertions skips the larger scenes.
