/** Carbon's motion: its productive curves for work, its expressive ones for what
 *  arrives or opens. https://carbondesignsystem.com/elements/motion/overview/ */

import type { Transition, Variants } from 'motion/react';

const standard = [0.2, 0, 0.38, 0.9] as const;
const entrance = [0, 0, 0.38, 0.9] as const;
const entranceExpressive = [0, 0, 0.3, 1] as const;
const exit = [0.2, 0, 1, 0.9] as const;

/** duration-moderate-02: things that change place or size. */
export const move: Transition = { duration: 0.24, ease: standard };
/** duration-fast-02: small things that appear under the pointer. */
export const pop: Transition = { duration: 0.11, ease: entrance };
/** Panels. */
export const slide: Transition = { duration: 0.24, ease: standard };
/** duration-moderate-01 */
export const fold: Transition = { duration: 0.15, ease: standard };
export const fade: Transition = { duration: 0.11, ease: entrance };
export const leave: Transition = { duration: 0.07, ease: exit };

/** A message arriving. */
export const rise: Variants = {
    hidden: { opacity: 0, y: 8 },
    shown: { opacity: 1, y: 0, transition: { duration: 0.24, ease: entranceExpressive } },
    gone: { opacity: 0, transition: leave },
};

/** A page taking another's place. */
export const page: Variants = {
    hidden: { opacity: 0, y: 4 },
    shown: { opacity: 1, y: 0, transition: { duration: 0.24, ease: entranceExpressive } },
    gone: { opacity: 0, transition: leave },
};
