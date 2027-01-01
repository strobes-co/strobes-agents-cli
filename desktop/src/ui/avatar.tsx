/** The agent: the Strobes star in dots. It twinkles while it works. */

import React from 'react';

// Rows of the star: how brightly each dot is lit.
const ROWS = [
    '.....1.....', '.....2.....', '....121....', '....232....', '..1123211..', '12233433221',
    '..1123211..', '....232....', '....121....', '.....2.....', '.....1.....',
];

const DOTS = ROWS.flatMap((row, y) =>
    [...row].flatMap((c, x) => (c === '.' ? [] : [{ x, y, level: Number(c) }])),
);

const Avatar: React.FC<{ isWorking?: boolean }> = ({ isWorking = false }) => (
    <span className={isWorking ? 'avatar avatar--on' : 'avatar'} aria-hidden>
        <svg width="28" height="28" viewBox="0 0 11 11">
            {DOTS.map(({ x, y, level }) => (
                <circle
                    key={`${x},${y}`}
                    cx={x + 0.5}
                    cy={y + 0.5}
                    r={0.42}
                    opacity={0.25 + level * 0.19}
                    style={{ animationDelay: `${((x * 7 + y * 13) % 11) * -0.17}s` }}
                />
            ))}
        </svg>
    </span>
);

export default Avatar;
