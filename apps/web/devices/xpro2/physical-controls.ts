import type { PhysicalControls } from 'fujimod';
import controls from '../../../../catalog/bodies/xpro2/controls.json' with { type: 'json' };

// The catalog schema checks the JSON, whose inferred string types are wider than the SDK enums.
export const physicalControls = controls as unknown as PhysicalControls;

/** Whether a catalog control, or one of its directions or positions, is among `inputs`. */
const offers = (inputs: ReadonlySet<string>, id: string) =>
  inputs.has(id) || [...inputs].some((input) => input.startsWith(`${id}.`));

/**
 * The catalog controls a runtime graph's contact catalog does not list at all, as
 * unavailable inputs. Controls the graph lists keep the graph's own entries.
 */
export function unavailableControls(listed: ReadonlySet<string>) {
  return Object.entries(physicalControls.controls)
    .filter(([id]) => !offers(listed, id))
    .map(([id, control]) => ({
      id,
      label: control.name,
      kind: control.behavior?.kind ?? 'button',
      supported: false,
      unavailable: 'Emulation is unavailable for this X-Pro2 control.',
    }));
}
