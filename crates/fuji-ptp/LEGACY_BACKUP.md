# Reviewed offline X100F, X-T3 and GFX 50R backup edits

`backup::legacy` can plan edits to the published sample layouts for X100F
(5,660 bytes) and X-T3 (33,404 bytes), and to the [GFX 50R](#gfx-50r) layout
(5,660 bytes, settings layout version 4). The existing header/model/size checks
remain mandatory. The X100F and X-T3 source records no firmware version. These APIs create
a local candidate in memory. No device or file operations are performed.

The offline example previews a recipe patch. Append `--output edited.dat`
to save the result under a new name. Existing files are never overwritten.

```sh
cargo run -p fujimod-fuji-ptp --example settings_file -- legacy-plan xt3.dat 1 recipe.json
```

```rust,ignore
let inspector = backup::legacy::Inspector::new(&original)?;
let plan = inspector.plan_recipe(3, &recipe)?;
// Present plan.changes(), plan.consequences(), and plan.checksum_change().
// After the caller explicitly requests the reviewed result:
let edited = plan.apply(&original)?;
// The application chooses whether and where to save edited.bytes().
```

`plan_recipe(slot, &Recipe)` converts the recipe's settings into a grouped plan.
The recipe name is descriptive and never renames a bank implicitly.
`plan_edits(&[SlotEdit { slot, setting, value }])` can edit multiple slots in one
plan. `plan_with_names(edits, &[NameEdit { slot, name }])` adds explicit X-T3
name changes. Use C1–C7. Duplicate
settings or names in a group are rejected, even if their requested values agree.

Planning validates the entire group before returning anything applicable. It
rejects unsupported properties, values without an exact documented encoding,
and edited fields whose original code is unknown. Unrelated unknown fields are
left untouched. There is no rounding, clamping, nearest-Kelvin conversion,
unsupported-field omission, or partial success. Exact known no-ops are accepted.
The plan exposes its field/name differences, semantic consequences, and checksum
change; its private source and candidate bytes cannot be replaced or deserialized.
Debug formatting excludes the backup header/body identity.

The final grouped state determines dependencies. An actual Color change requires
a known color film in that slot; a group may select that film and change Color
in either input order. Kelvin changes require final Kelvin white balance.
Known no-ops on inactive stored values are allowed. Film and WB changes produce
explicit `Consequence` entries. Stored color/Kelvin bytes remain unchanged unless
edited, and the newly selected mode decides which values are active. WB-shift
storage is unmapped here: its bytes are preserved, but changing WB can select
other stored shifts. This is a file plan, not a reproduction of live camera
write side effects.

Supported values are the exact inverse of the inspector's verified mappings:
film choices per body, nine WB modes, DR Auto/100/200/400, the non-linear Color
lookup, integer Sharpness and NR, whole-step Highlight/Shadow, Grain OFF, and
X-T3 Color Chrome. Half-step tones are rejected. Strength-only WEAK/STRONG grain
cannot accept a portable size-bearing choice without discarding its size, so
those edits are rejected. Only Kelvin index 10 / 5000 K is established by this
reader, and index 12 / 4500 K on GFX 50R: other temperatures and unknown
original indices are rejected. GFX 50R also has Color Chrome and Smooth Skin
OFF and WEAK. X-T3
ETERNA is not accepted for X100F. No newer film simulation is inferred.

X-T3 names accept zero to fifteen printable ASCII bytes, with no silent
transliteration or truncation. Only the existing name and necessary new name/
terminator bytes are cleared; opaque trailing bytes beyond that span survive.
X100F name edits are unsupported, and so are GFX 50R ones: its name is read,
but the longest name the camera accepts is unmeasured. A name-only plan still validates the layout
and X-T3 checksum.

An X-T3 source must initially match the published checksum calculation. The
candidate adjusts the stored 16-bit checksum by the exact changed-byte delta
and then independently checks the candidate with the same published layout
rule. X100F has no established whole-file rule in this map, so no checksum
bytes are changed. Neither rule establishes authenticity or compatibility with
an unidentified firmware. A GFX 50R candidate is always sealed with its
[upload checksum](#gfx-50r), whatever the source stored;
`EditPlan::upload_checksum_change` reports both values.

`EditPlan::apply(&source)` requires byte-for-byte equality with the original
file, including body identity, unknown bytes and checksum. A changed file is
rejected even if its model, size and checksum agree. Applying returns a new
`SettingsFile` without changing the original. No files are written by the
library. The application must use an explicit save action and its own path/
overwrite policy. An edited file will fail the original download receipt check.
For a qualified USB upload, pass the plan to [`RestoreRequest::LegacyBanks`](RESTORE.md)
on the exact recovery download. GFX 50R is not qualified for upload here.

The independently implemented mappings, X-T3
name span and checksum parameters are documented by
[grawji, pinned 7cd98fe46b48ee0112b784b12019fbfd78a77838](https://github.com/p5k369/grawji/blob/7cd98fe46b48ee0112b784b12019fbfd78a77838/src/grawji/camera/backup_recipe.py)
([GPL-3.0 source](https://github.com/p5k369/grawji/blob/7cd98fe46b48ee0112b784b12019fbfd78a77838/LICENSE)). The
[public protocol reference](https://github.com/zgrimz/fujifilm-ptp-reference/blob/d78c79b7558169bace8cace483daf6975eb148aa/docs/01-transport.md#settings-backup-and-restore)
(CC BY 4.0) distinguishes the reported X100F/X-T3 bodies from untested aliases
and discusses model-specific checksum evidence. This editor deliberately has
stricter value, source-file and atomic-plan checks than the upstream writer.

Synthetic tests cover signed mappings, atomic rejection, final-state dependencies,
no-ops, unknown-byte and identity preservation, stale-file refusal, name bounds
and padding, initial checksum rejection and candidate checksum consistency.
The GFX 50R tests are synthetic in the same way. No hardware is involved.

## GFX 50R

Measured by an owner on one GFX 50R, firmware 3.11, by saving one custom
setting at a time on the camera and comparing downloads. No camera file is
included. The file is 5,660 bytes like the X100F one and is accepted only as
model `GFX 50R` with settings layout version 4 (the byte at 452).

| Fact                        | Where                                                                                              | Evidence                                                                         |
| --------------------------- | -------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| Seven slots, 256 bytes each | from 3,868; film simulation at slot + 41                                                           | Factory slots read 0, 3, 1, 13, 12, 11, 14                                       |
| X100F field positions       | white balance, Kelvin, noise reduction, dynamic range, color, sharpness, highlight, shadow         | One before/after comparison each                                                 |
| Color Chrome                | slot + 53, before Grain at slot + 54                                                               | 2 = STRONG, Grain 1 = WEAK                                                       |
| Smooth Skin                 | slot + 136                                                                                         | 1 = WEAK; STRONG unmeasured                                                      |
| Kelvin index                | counted down from 10,000 K                                                                         | 12 = 4500 K                                                                      |
| Name                        | ASCII from slot + 110, zero padded                                                                 | Read only; the limit is unmeasured, and the next mapped field is 26 bytes on     |
| ISO                         | slot + 73; slot + 74 holds the auto preset last chosen                                             | 1 = AUTO1, 2 = AUTO2, 13 = 100, 15 = 160, 25 = 1600: fixed values in third stops |
| White balance shift         | one red, blue pair per white balance mode from 668, stored as 9 - shift; the Kelvin pair is at 676 | A slot saved at 4500 K, R+2 B-2 changed only 676 and 677 (7 and 11)              |
| Upload checksum             | `u32` at 3,108                                                                                     | See below                                                                        |

The white balance shift is shared: every slot on one white balance mode reads
that mode's pair, and the shift bytes inside a slot stayed at 9. `inspect_look`
reports the shift for a Kelvin slot only; the other modes' positions in the
table are unmeasured, and no shift is editable here, since an edit would change
every slot on that mode. ISO has no portable setting and is not mapped. The
camera saved DR400 at ISO 160 without complaint, so it does not enforce a
dynamic range floor on a slot.

`upload_checksum()` is the byte sum of 168..3,720, with its own four bytes
counted as zero, plus the slots at 3,868..5,660. It matched a download from a
camera that had never been restored, and files sealed with it were accepted
over USB and their slot changes read back. A download made after any restore
no longer satisfies it: the stored value was high by the byte sum of the
checksum last uploaded, on two different states. So `checksum()` stays `None`
for this body, a source file is never refused for its stored sum, and a
readback cannot expect the uploaded checksum bytes back. Because of that last
point `RestoreRequest::LegacyBanks` and `Original` do not accept a GFX 50R yet.

The body has no custom setting properties over USB: in USB RAW CONV./BACKUP
RESTORE mode, reading and writing `0xD18C` both answer `0x200A`.
