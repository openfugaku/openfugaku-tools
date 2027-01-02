/** The home page's short list, picked by hand for one release day. The home page keeps the
 * last list and names its release once a newer one is out; other pages show it only with
 * the release it describes, and only when that release names no highlights of its own. */
export const highlights: {
  release: string;
  items: readonly { models: readonly string[]; title: string; text: string }[];
} = {
  release: '2026.12.31',
  items: [
    {
      models: ['X-T20', 'X-T4', 'X-E5', 'X-S10'],
      title: 'Four new cameras',
      text: 'Fujimod has its first public release for each of them.',
    },
    {
      models: ['X-T20'],
      title: 'RAW and recipe editors',
      text: 'Edit RAW photos in the camera, or build a recipe over live view and see its effect on the scene.',
    },
    {
      models: ['X-T4'],
      title: 'Pixel shift and 3:2 movies',
      text: 'Take 20 pixel-shifted photos with one press to merge on a computer, or record the taller 3:2 picture in 4K and Full HD.',
    },
    {
      models: ['X-S10'],
      title: 'USB webcam',
      text: 'Turn on USB WEBCAM and plug in the cable to use the camera as a webcam, with no extra software on the computer.',
    },
    {
      models: ['X-E2S'],
      title: 'Handheld focus stacking',
      text: 'FOCUS STACKING lines up shots that moved or turned between frames.',
    },
    {
      models: ['X70'],
      title: 'Menus in your language',
      text: 'Fujimod follows the camera’s language setting, now with Simplified Chinese.',
    },
  ],
};
