/** Provider marks, as in the web app's model picker (strobes-fe provider-icons.tsx). */

import React from 'react';

interface IconProps {
    size?: number;
    className?: string;
}

/**
 * Anthropic logo icon (simplified)
 */
export const AnthropicIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Anthropic"
    >
        <path d="M17.304 3.541h-3.672l6.696 16.918h3.672l-6.696-16.918zm-10.608 0l-6.696 16.918h3.78l1.344-3.541h6.468l1.344 3.541h3.78l-6.696-16.918h-3.324zm-.216 10.267l2.088-5.498 2.088 5.498h-4.176z" />
    </svg>
);

/**
 * AWS logo icon (simplified)
 */
export const AwsIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Amazon Web Services"
    >
        <path d="M6.763 10.036c0 .296.032.535.088.71.064.176.144.368.256.576.04.063.056.127.056.183 0 .08-.048.16-.152.24l-.503.335a.383.383 0 0 1-.208.072c-.08 0-.16-.04-.239-.112a2.47 2.47 0 0 1-.287-.375 6.18 6.18 0 0 1-.248-.471c-.622.734-1.405 1.101-2.347 1.101-.67 0-1.205-.191-1.596-.574-.391-.384-.59-.894-.59-1.533 0-.678.239-1.23.726-1.644.487-.415 1.133-.623 1.955-.623.272 0 .551.024.846.064.296.04.6.104.918.176v-.583c0-.607-.127-1.03-.375-1.277-.255-.248-.686-.367-1.3-.367-.28 0-.568.031-.863.103-.296.072-.583.16-.862.272a2.287 2.287 0 0 1-.28.104.488.488 0 0 1-.127.023c-.112 0-.168-.08-.168-.247v-.391c0-.128.016-.224.056-.28a.597.597 0 0 1 .224-.167c.279-.144.614-.264 1.005-.36a4.84 4.84 0 0 1 1.246-.151c.95 0 1.644.216 2.091.647.439.43.662 1.085.662 1.963v2.586zm-3.24 1.214c.263 0 .534-.048.822-.144.287-.096.543-.271.758-.51.128-.152.224-.32.272-.512.047-.191.08-.423.08-.694v-.335a6.66 6.66 0 0 0-.735-.136 6.02 6.02 0 0 0-.75-.048c-.535 0-.926.104-1.19.32-.263.215-.39.518-.39.917 0 .375.095.655.295.846.191.2.47.296.838.296zm6.41.862c-.144 0-.24-.024-.304-.08-.064-.048-.12-.16-.168-.311L7.586 5.55a1.398 1.398 0 0 1-.072-.32c0-.128.064-.2.191-.2h.783c.151 0 .255.025.31.08.065.048.113.16.16.312l1.342 5.284 1.245-5.284c.04-.16.088-.264.151-.312a.549.549 0 0 1 .32-.08h.638c.152 0 .256.025.32.08.063.048.12.16.151.312l1.261 5.348 1.381-5.348c.048-.16.104-.264.16-.312a.52.52 0 0 1 .311-.08h.743c.127 0 .2.065.2.2 0 .04-.009.08-.017.128a1.137 1.137 0 0 1-.056.2l-1.923 6.17c-.048.16-.104.263-.168.311a.51.51 0 0 1-.303.08h-.687c-.151 0-.255-.024-.32-.08-.063-.056-.119-.16-.15-.32l-1.238-5.148-1.23 5.14c-.04.16-.087.264-.15.32-.065.056-.177.08-.32.08zm10.256.215c-.415 0-.83-.048-1.229-.143-.399-.096-.71-.2-.918-.32-.128-.071-.215-.151-.247-.223a.563.563 0 0 1-.048-.224v-.407c0-.167.064-.247.183-.247.048 0 .096.008.144.024.048.016.12.048.2.08.271.12.566.215.878.279.319.064.63.096.95.096.502 0 .894-.088 1.165-.264a.86.86 0 0 0 .415-.758.777.777 0 0 0-.215-.559c-.144-.151-.416-.287-.807-.414l-1.157-.36c-.583-.183-1.014-.454-1.277-.813a1.902 1.902 0 0 1-.4-1.158c0-.335.073-.63.216-.886.144-.255.335-.479.575-.654.24-.184.51-.32.83-.415.32-.096.655-.136 1.006-.136.175 0 .359.008.535.032.183.024.35.056.518.088.16.04.312.08.455.127.144.048.256.096.336.144a.69.69 0 0 1 .24.2.43.43 0 0 1 .071.263v.375c0 .168-.064.256-.184.256a.83.83 0 0 1-.303-.096 3.652 3.652 0 0 0-1.532-.311c-.455 0-.815.071-1.062.223-.248.152-.375.383-.375.71 0 .224.08.416.24.567.159.152.454.304.877.44l1.134.358c.574.184.99.44 1.237.767.247.327.367.702.367 1.117 0 .343-.072.655-.207.926-.144.272-.336.511-.583.703-.248.2-.543.343-.886.447-.36.111-.734.167-1.142.167zM21.698 16.207c-2.626 1.94-6.442 2.969-9.722 2.969-4.598 0-8.74-1.7-11.87-4.526-.247-.223-.024-.527.272-.351 3.384 1.963 7.559 3.153 11.877 3.153 2.914 0 6.114-.607 9.06-1.852.439-.2.814.287.383.607zM22.792 14.961c-.336-.43-2.22-.207-3.074-.103-.255.032-.295-.192-.063-.36 1.5-1.053 3.967-.75 4.254-.399.287.36-.08 2.826-1.485 4.007-.215.184-.423.088-.327-.151.32-.79 1.03-2.57.695-2.994z" />
    </svg>
);

/**
 * MiniMax logo icon (simplified)
 */
export const MiniMaxIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="MiniMax"
    >
        <path d="M12 2L2 7l10 5 10-5-10-5zM2 17l10 5 10-5M2 12l10 5 10-5" />
    </svg>
);

/**
 * Moonshot AI logo icon — crescent moon, matching Moonshot's brand identity.
 * Used for all Moonshot models (Kimi K2 Thinking, Kimi K3, etc.).
 */
export const MoonshotIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Moonshot AI"
    >
        <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
    </svg>
);

/**
 * Google logo icon (simplified)
 */
export const GoogleIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Google"
    >
        <path d="M22.56 12.25c0-.78-.07-1.53-.2-2.25H12v4.26h5.92a5.06 5.06 0 0 1-2.2 3.32v2.77h3.57c2.08-1.92 3.28-4.74 3.28-8.1z" fill="#4285F4" />
        <path d="M12 23c2.97 0 5.46-.98 7.28-2.66l-3.57-2.77c-.98.66-2.23 1.06-3.71 1.06-2.86 0-5.29-1.93-6.16-4.53H2.18v2.84C3.99 20.53 7.7 23 12 23z" fill="#34A853" />
        <path d="M5.84 14.09c-.22-.66-.35-1.36-.35-2.09s.13-1.43.35-2.09V7.07H2.18C1.43 8.55 1 10.22 1 12s.43 3.45 1.18 4.93l2.85-2.22.81-.62z" fill="#FBBC05" />
        <path d="M12 5.38c1.62 0 3.06.56 4.21 1.64l3.15-3.15C17.45 2.09 14.97 1 12 1 7.7 1 3.99 3.47 2.18 7.07l3.66 2.84c.87-2.6 3.3-4.53 6.16-4.53z" fill="#EA4335" />
    </svg>
);

/**
 * Z.AI (GLM) logo icon (simplified)
 */
export const ZaiIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Z.AI"
    >
        <path d="M5 5h14v2H9.41L19 16.59V19H5v-2h9.59L5 7.41V5z" />
    </svg>
);

/**
 * OpenAI logo icon — stylised hex / spirograph mark matching OpenAI's brand.
 */
export const OpenAIIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="OpenAI"
    >
        <path d="M22.282 9.821a5.985 5.985 0 0 0-.516-4.91 6.046 6.046 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a5.985 5.985 0 0 0-3.998 2.9 6.046 6.046 0 0 0 .743 7.097 5.98 5.98 0 0 0 .51 4.911 6.051 6.051 0 0 0 6.515 2.9A5.985 5.985 0 0 0 13.26 24a6.056 6.056 0 0 0 5.772-4.206 5.99 5.99 0 0 0 3.997-2.9 6.056 6.056 0 0 0-.747-7.073zM13.26 22.43a4.476 4.476 0 0 1-2.876-1.04l.141-.081 4.779-2.758a.795.795 0 0 0 .392-.681v-6.737l2.02 1.168a.071.071 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494zM3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085 4.783 2.759a.771.771 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646zM2.34 7.896a4.485 4.485 0 0 1 2.366-1.973V11.6a.766.766 0 0 0 .388.676l5.815 3.355-2.02 1.168a.076.076 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855-5.833-3.387 2.019-1.164a.076.076 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.411-.667zm2.01-3.023-.141-.085-4.774-2.782a.776.776 0 0 0-.785 0L9.409 9.23V6.897a.066.066 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08L8.704 5.46a.795.795 0 0 0-.393.681zm1.097-2.365 2.602-1.5 2.607 1.5v2.999l-2.597 1.5-2.607-1.5z" />
    </svg>
);

/**
 * xAI logo icon (the stylised Grok "X" mark)
 */
export const XaiIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="xAI"
    >
        <path d="M3.005 21.6 10.2 11.34l.001.002 1.17 1.669L5.47 21.6H3.005zM6.9 2.4l10.99 15.69a.9.9 0 0 0 .737.384h1.729L9.37 2.4H6.9zm7.63 6.66L20.995 2.4h-2.46l-4.93 6.99 1.17 1.668-.245-.008-.001.002.001-.002z" />
        <path d="M18.53 21.6 12.6 13.14l1.17-1.668L20.995 21.6h-2.465z" />
    </svg>
);

/**
 * Strobie — the Strobes mascot (green four-point star with eyes). Same body
 * path, fill, ink outline and eyes as the brand kit's strobie() drawing, minus
 * the glow, scaled to icon size. Used for SAI, the Strobes-hosted model.
 */
export const StrobieIcon: React.FC<IconProps> = ({ size = 16, className }) => {
    const fillId = `strobie-fill-${React.useId().replace(/:/g, '')}`;
    return (
        <svg
            width={size}
            height={size}
            viewBox="-128 -128 256 256"
            className={className}
            aria-label="Strobes"
        >
            <defs>
                <linearGradient id={fillId} x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0" stopColor="#6FDC8C" />
                    <stop offset="1" stopColor="#24A148" />
                </linearGradient>
            </defs>
            <path
                d="M 0 -118 C 10 -44, 44 -12, 96 0 C 44 12, 10 44, 0 118 C -10 44, -44 12, -96 0 C -44 -12, -10 -44, 0 -118 Z"
                fill={`url(#${fillId})`}
                stroke="#0D1619"
                strokeWidth="10"
                strokeLinejoin="round"
            />
            <ellipse cx="-16" cy="-12" rx="8.5" ry="15" fill="#0D1619" />
            <ellipse cx="16" cy="-12" rx="8.5" ry="15" fill="#0D1619" />
            <circle cx="-13" cy="-19" r="3" fill="#fff" />
            <circle cx="19" cy="-19" r="3" fill="#fff" />
        </svg>
    );
};

/**
 * BYOM ("Bring Your Own Model") icon — a stylised plug glyph signalling
 * that the model is connected via a customer-supplied endpoint.
 */
export const ByomIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="currentColor"
        className={className}
        aria-label="Custom model"
    >
        <path d="M9 2v4H7v4a3 3 0 0 0 2 2.83V16a4 4 0 0 0 3 3.87V22h2v-2.13A4 4 0 0 0 17 16v-3.17A3 3 0 0 0 19 10V6h-2V2h-2v4H11V2H9zm0 6h8v2a1 1 0 0 1-1 1h-6a1 1 0 0 1-1-1V8z" />
    </svg>
);

/**
 * Smart Router icon — a branching arrows glyph signalling automatic, per-task
 * model selection rather than a fixed provider.
 */
export const RouterIcon: React.FC<IconProps> = ({ size = 16, className }) => (
    <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        className={className}
        aria-label="Smart Router"
    >
        <path d="M4 12h6l3-5h7" />
        <path d="M13 17h7" />
        <path d="M17 4l3 3-3 3" />
        <path d="M17 14l3 3-3 3" />
        <circle cx="4" cy="12" r="1.6" fill="currentColor" stroke="none" />
    </svg>
);

/** By name and id: the server says how a model is served, not who made it. */
export const ModelIcon: React.FC<{ id: number; name: string; size?: number }> = ({ id, name, size = 15 }) => {
    if (id === 46) return <StrobieIcon size={size + 2} />;
    if (id === 999) return <RouterIcon size={size} />;
    const by: [RegExp, React.FC<IconProps>][] = [
        [/claude|sonnet|opus|haiku|mythos/i, AnthropicIcon], [/gpt|openai|daybreak/i, OpenAIIcon], [/gemma|gemini/i, GoogleIcon],
        [/grok/i, XaiIcon], [/kimi/i, MoonshotIcon], [/glm/i, ZaiIcon], [/nova|ergo|amazon/i, AwsIcon], [/minimax/i, MiniMaxIcon],
    ];
    const Icon = by.find(([pattern]) => pattern.test(name))?.[1] ?? ByomIcon;
    // Brands with a colour of their own keep it; the rest are drawn in the text's.
    return <Icon size={size} className={Icon === AnthropicIcon ? 'brand--anthropic' : Icon === AwsIcon ? 'brand--aws' : undefined} />;
};
