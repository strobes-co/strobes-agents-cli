/** The agent: Strobie. It blinks, and bobs while it works. */

import React from 'react';

const Avatar: React.FC<{ isWorking?: boolean }> = ({ isWorking = false }) => (
    <span className={isWorking ? 'avatar avatar--on' : 'avatar'} aria-hidden>
        <svg width="28" height="28" viewBox="-128 -128 256 256">
            <path d="M 0 -118 C 10 -44, 44 -12, 96 0 C 44 12, 10 44, 0 118 C -10 44, -44 12, -96 0 C -44 -12, -10 -44, 0 -118 Z" fill="#42be65" />
            <g className="avatar__eyes" fill="#0d1619">
                <ellipse cx="-16" cy="-10" rx="9" ry="16" />
                <ellipse cx="16" cy="-10" rx="9" ry="16" />
            </g>
        </svg>
    </span>
);

export default Avatar;
