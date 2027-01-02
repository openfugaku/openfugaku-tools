import type { ControlInput } from 'fujimod/emulator';

const choices = (ids: string[]) => ids.map((id) => ({ id, label: id }));

/**
 * Firmware-free fixture of the X-M5 1.30 session input contract, derived from
 * catalog/bodies/xm5/controls.json and emulator-xp5-board's ladder_controls
 * and panel compilation. A mounted lens supplies its available aperture stops.
 * The scanner names the focus-stick center 'focus_stick', not '.press'.
 */
export const xm5Inputs: ControlInput[] = [
  ...[
    'drive_delete_button',
    'playback_button',
    'focus_stick',
    'menu_ok_button',
    'disp_back_bluetooth_button',
    'movie_recording_button',
    'ael_afl_button',
    'focus_stick.down',
    'focus_stick.left',
    'focus_stick.right',
    'focus_stick.up',
    'quick_menu_button',
    'front_command_dial.press',
  ].map((id) => ({ id, label: id, kind: 'button', supported: true })),
  {
    id: 'film_simulation_dial',
    label: 'Film simulation dial',
    kind: 'dial',
    supported: true,
    initial: 'PROVIA/STANDARD',
    positions: choices([
      'PROVIA/STANDARD',
      'C',
      'FS3',
      'FS2',
      'FS1',
      'ACROS',
      'NOSTALGIC Neg.',
      'CLASSIC Neg.',
      'REALA ACE',
      'CLASSIC CHROME',
      'ASTIA/SOFT',
      'Velvia/VIVID',
    ]),
  },
  {
    id: 'mode_dial',
    label: 'Mode dial',
    kind: 'dial',
    supported: true,
    initial: 'Vlog',
    positions: choices(['AUTO', 'P', 'S', 'A', 'M', 'C1', 'C2', 'C3', 'C4', 'FILTER', 'F', 'Vlog']),
  },
  {
    id: 'shutter_button',
    label: 'Shutter button',
    kind: 'shutter',
    supported: true,
    stages: choices(['half', 'full']),
  },
  {
    id: 'aperture_ring',
    label: 'Aperture ring',
    kind: 'ring',
    supported: true,
    initial: 'A',
    positions: choices(['A', '2.8', '4', '5.6', '8', '11', '16', '22']),
  },
  ...['front_command_dial', 'rear_command_dial'].map((id) => ({
    id,
    label: id,
    kind: 'rotary',
    supported: true,
    relative: true,
  })),
];
