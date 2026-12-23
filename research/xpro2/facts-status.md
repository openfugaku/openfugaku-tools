# X-Pro2 5.11: facts still missing compared with the X-T20 2.11

This note compares the public records of X-Pro2 5.11 with those of X-T20 2.11,
the X-Processor Pro body whose research steps pass. It says which facts are
missing, where each one comes from, and whether a contributor can produce it.
It is based on this branch, whose parent is `032492ef2`, on 2026-12-21.
**(inferred)** marks a conclusion the public repository does not state.

## What "facts" means

The word covers two sets. Only the second is public.

1. **The pipeline's facts document.** `progress.generated.json` counts it:
   13 of 23 for the X-Pro2, 34 of 34 for the X-T20. The maintainers' private
   pipeline writes both the document and the counts. The repository has only
   the totals (`FactCount` in `crates/catalog/src/progress.rs`) and, in
   `catalog/generation.generated.json`, the locators that failed. The list of
   the 23 facts is not published, nor is the reason the X-T20 has 34.
2. **The catalog records** in `catalog/firmware/<body>/<version>/`. Each has a
   schema, a loader and one generator. A contributor can write these.

A new catalog record does not change the count. Only a pipeline run does.

## The ten missing pipeline facts

`generation.generated.json` lists ten failed top-level locators for the X-Pro2,
and 23 - 13 is ten. They are probably the same ten **(inferred)**: other
bodies do not always show that match (X100F 2.12 lacks one fact and lists nine
failures), and the file may come from another run than the count. The X-T20
lists no failure.

| Pipeline locator | X-Pro2 failure reported | Public equivalent | Can a contributor produce it? |
|---|---|---|---|
| `ui_mode` | UI mode family lacks its expected current-mode load (`0xabbc3c`) | `rec-readiness` holds the UI, pending and system mode words | The addresses are published. The pipeline fact needs its verifier to accept the variant below. |
| `ui_modes` | same | only the REC mode value, in `rec-readiness` | No public record holds the full mode list. |
| `menu_cursor` | `menu_cursor_set_node`: 0 candidates | `first-start` holds the cursor word (**added here**) | The address is published. The locator is private. |
| `framebuffer` | needs a runtime scanout | none | No public record. X-T2 4.41 reports the same failure and still counts 34 of 34. |
| `remote_menu` | same as `ui_mode` | none | Out of scope for this task: menus driven over the debug connection. |
| `ff80_limits`, `usb_normal_ids`, `app80`, `service_entry`, `debug_enable` | see the file | none | Out of scope for this task: service mode, USB commands and debug access. Not analysed. |

The nested entry `service_exit.jig_deinit_link` is also out of scope.

### Addresses that may help the private locators

These are ordinary user-interface routines. The X-Pro2 has each of them,
compiled differently from the X-T20.

| Item | X-T20 2.11 | X-Pro2 5.11 | Difference |
|---|---|---|---|
| Mode predicate named by the pipeline | `0xbf02d8` | `0xabbc3c` | The X-T20 also accepts modes 3 and 5. The X-Pro2 tests its byte `0x10a8339` first, then only `(mode & 0xfd) == 4`. |
| Current menu descriptor | `0x113a880` | `0x1003980` | none |
| Cursor of the current menu | `0x113a888` | `0x1003988` | none |
| Routine that enters and leaves a menu, probably `menu_cursor_set_node` **(inferred)** | `0x138f704` | `0x126e31c` | Same steps. The array offsets of the menu history are computed in another order, so equal-code matching fails. |
| Settings getter, by `UI_SETP_` ID | `0xbe4bac` | `0xaafc08` | `0x424` settings against `0x459` |
| Value tables, by `UI_SETP_` ID | `0xf6f0c8` | `0xe1ee84` | none |

## Catalog records, file by file

| Record | X-T20 2.11 | X-Pro2 5.11 | Generator in this repository |
|---|---|---|---|
| `firmware.json` | yes | yes, with a `dram_address_space` limit | hand-authored |
| `application-startup` | yes | yes | `xpp_application_startup.py`; reproduces both |
| `rec-readiness` | yes | yes | `xpp_rec_readiness.py` |
| `control-ids` | yes, 86 inputs | yes, 157 inputs | `xpp_control_ids.py`; reproduces the X-Pro2 record. It does not support the X-T20's `scanner_row` bindings. |
| `control-links.json` | yes | yes | hand-authored |
| `first-start` | yes | **added here** | `xpp_first_start.py`; reproduces both |
| `settings` | 5 settings | 4, now 5: **`function_buttons` added here** | `xpp_settings.py`, `xpp_settings_profile.py`, `xpp_function_buttons.py` |
| `ui-setting-names` | yes | yes | private |
| `ui-scene-names` | yes | **does not apply** | `xpp_ui_scene_names.py`. The X-Pro2 update has no `UILIB_SUB_SCR_` string, so it has no names to list. |
| `memory-reservations` | yes | yes; regenerated on branch `xpro2-mod-memory` | `xpp_memory_reservations.py` on that branch |
| `bulk`, `state` | yes | yes; corrected on branch `xpro2-static-records` | `xpp_bulk.py`, `xpp_state.py` on that branch |
| `flash` | yes | yes | private |

Neither body has `card-files`, `restart`, `service-workflow` or `execution`
records. The pipeline reports that X-Processor Pro has no card-call mechanism
and no service-workflow locator.

## What this branch adds

### `first-start.generated.json`

The START MENU's language rows and the calendar editor. The menu descriptors,
the language rows, the stored value of each language and the calendar's menu
index are read from the update. The two RAM addresses are ported by code.

```sh
python3 scripts/locators/xpp_first_start.py xt20 2.11 FWUP0013.DAT --reference xt20 2.11 FWUP0013.DAT --check
python3 scripts/locators/xpp_first_start.py xpro2 5.11 FWUP0008.DAT --reference xt20 2.11 FWUP0013.DAT --check
```

The 35 languages have the same order, keys and values as on the X-T20. An
emulator run of X-Pro2 5.11 without saved settings agrees with the addresses:

| Step | Read from emulated memory |
|---|---|
| START MENU shown | menu descriptor `0xd1f7a0` (`menu_node`), cursor 12, the Japanese row |
| DOWN | cursor 13 |
| MENU/OK | descriptor `0xd4ce04`, the calendar's first field, menu index `0x57` (`date_kind`); `date_editor` holds 2016-01-01 00:00 |

Only the EXR II start uses this record to answer the menus by itself. On
X-Processor Pro it is data, and the emulator's behavior does not change.

### `settings`: `function_buttons`

The assignment of the first function button is byte 347 of the main profile,
and IMAGE SIZE is 4. The profile defaults could not place it, because each body
ships other assignments. The locator compares the bytes that the stock settings
getter reads for `UI_SETP_FUNC_SET` and for `UI_SETP_LANGUAGE`, whose offset is
known. On the X-T20 this gives the published offset, 351.

```sh
python3 scripts/locators/xpp_function_buttons.py xt20 2.11 FWUP0013.DAT --reference xt20 2.11 FWUP0013.DAT --check
python3 scripts/locators/xpp_function_buttons.py xpro2 5.11 FWUP0008.DAT --reference xt20 2.11 FWUP0013.DAT --check
```

In the emulator, choosing IMAGE SIZE for Fn1 changed slot 0 from 25 (MOVIE) to 4
in every live copy of the settings once the menu closed. A start with the
setting already in the stored profile was not run.

## Progress steps

Every step is graded by the private pipeline. This branch does not make a step
pass.

- **`research`** ("Update file registered, unpacked and its corpus exported").
  The public part is complete: the update's identity is in `firmware.json` and
  `firmware-versions.generated.json`, its download is in
  `configurations/firmware-downloads.json`, and `scripts/locators/xpp_image.py`
  unpacks it. The corpus is the function index that `crates/corpus` can hold.
  That crate ships no index, and nothing in the repository exports one or
  records this step. It needs a maintainer to register the update and run the
  export **(inferred)**. Nothing was found to fix here. `research/xpro2`
  (`prepare.py`, `data/`, `profiles/`) is a separate laboratory build and does
  not feed the step.
- **`analysis`** ("Function index built and facts located") needs that index and
  the missing facts above.
- **`controls`** is `not-run` although the records exist. The pipeline last
  reported that no body and firmware record was published, so it probably has
  not run since **(inferred)**.
- **`settings-layout`** is `stale` on both bodies.
- **`bulk-source`, `flash-reader`, `state-regions`, `restart-facts`,
  `xpp-sd-boot-v2-facts`** are out of scope for this task: service-mode reads,
  the USB restart request, and boot ROM and release start.

## What remains

1. A maintainer run of the pipeline on the X-Pro2, now that its records exist.
2. Private locators that accept the X-Pro2 variants of the menu and mode
   routines. The addresses above are a starting point.
3. `ui_modes` and `framebuffer`, which have no public record to fill.
4. The out-of-scope facts, which this task did not look at.
