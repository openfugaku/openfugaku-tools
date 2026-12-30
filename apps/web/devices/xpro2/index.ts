import panelData from '@fujimod/emulator-ui/panels/xpro2.json' with { type: 'json' };
import type { DevicePanel } from '@fujimod/emulator-ui/ui/layout';

export { physicalControls } from './physical-controls';

/** X-Pro2's hand-arranged panel, shared with the desktop window. */
export const panel: DevicePanel = panelData as DevicePanel;
