/** Tools agents can be connected to, and what each needs. Every entry is the
 *  vendor's own server; addresses and settings are from its documentation. */

export interface Field {
    key: string;
    label: string;
    placeholder?: string;
    initial?: string;
    isSecret?: boolean;
    isOptional?: boolean;
    options?: { value: string; label: string }[];
}

type Values = Record<string, string>;

export interface Way {
    id: string;
    label: string;
    /** What to do first, in order. */
    steps: string[];
    link?: { label: string; url: string };
    fields: Field[];
    /** Offered where the vendor has a read-only mode. */
    canWrite?: string;
    entry: (v: Values, write: boolean) => Record<string, unknown>;
    /** The browser opens for signing in once it is added; `own`: the tool itself opens it. */
    signIn?: 'app' | 'own';
    /** A program it needs on this computer. */
    needs?: 'uvx';
    /** Shown to copy: an administrator enters it when registering this app. */
    showsReturnAddress?: boolean;
}

export interface MarketItem {
    id: string;
    name: string;
    vendor: string;
    category: string;
    about: string;
    reads: string;
    changes: string;
    docs: string;
    ways: Way[];
}

/** mcp_auth.rs listens there. */
export const RETURN_ADDRESS = 'http://127.0.0.1:41957/callback';

const bearer = (token: string) => ({ Authorization: `Bearer ${token.trim()}` });
/** First runs download the tool. */
const DOWNLOAD_S = 120;
const FALCON_CLOUDS = [
    { value: 'us-1', label: 'US-1', api: 'https://api.crowdstrike.com', mcp: 'https://mcp.crowdstrike.com/v1' },
    { value: 'us-2', label: 'US-2', api: 'https://api.us-2.crowdstrike.com', mcp: 'https://mcp.us-2.crowdstrike.com/v1' },
    { value: 'eu-1', label: 'EU-1', api: 'https://api.eu-1.crowdstrike.com', mcp: 'https://mcp.eu-1.crowdstrike.com/v1' },
];
const falcon = (v: Values) => FALCON_CLOUDS.find((c) => c.value === v.cloud) ?? FALCON_CLOUDS[0];
const cloudField: Field = { key: 'cloud', label: 'Falcon cloud', initial: 'us-1', options: FALCON_CLOUDS.map(({ value, label }) => ({ value, label })) };

export const MARKET: MarketItem[] = [
    {
        id: 'burp', name: 'Burp Suite', vendor: 'PortSwigger', category: 'Web testing',
        about: 'Agents work in your own Burp: its proxy history, Repeater, Intruder and scanner.',
        reads: 'Proxy history, scanner issues, site map', changes: 'Sends requests to your targets',
        docs: 'https://portswigger.net/burp/pro/mcp-server',
        ways: [
            {
                id: 'pro', label: 'Professional',
                steps: ['Open Burp Suite Professional and sign in to your PortSwigger account.', 'In its Burp MCP settings, add an agent and copy the token. It starts with bmcp_.'],
                fields: [
                    { key: 'token', label: 'Agent token', placeholder: 'bmcp_…', isSecret: true },
                    { key: 'url', label: 'Address', initial: 'http://127.0.0.1:9877/mcp' },
                ],
                entry: (v) => ({ type: 'http', url: v.url, headers: bearer(v.token) }),
            },
            {
                id: 'extension', label: 'Extension',
                steps: ['In Burp, Professional or Community, install “MCP Server” from the BApp Store.', 'Turn it on in the MCP tab. By default, Burp asks you before it sends a request or shares its history.'],
                fields: [{ key: 'url', label: 'Address', initial: 'http://127.0.0.1:9876/mcp' }],
                entry: (v) => ({ type: 'http', url: v.url }),
            },
        ],
    },
    {
        id: 'cloudflare', name: 'Cloudflare', vendor: 'Cloudflare', category: 'Edge and DNS',
        about: 'DNS records, firewall rules, Zero Trust and the rest of Cloudflare’s API.',
        reads: 'What you allow on Cloudflare’s page', changes: 'Only what you allow there',
        docs: 'https://developers.cloudflare.com/agents/model-context-protocol/cloudflare/servers-for-cloudflare/',
        ways: [
            { id: 'browser', label: 'Sign in', steps: ['Your browser opens at Cloudflare. Pick the account and what agents may do there.'], fields: [], signIn: 'app', entry: () => ({ type: 'http', url: 'https://mcp.cloudflare.com/mcp' }) },
            {
                id: 'token', label: 'API token', steps: ['Create a token with only the permissions agents need. Read is enough for reviews.'], link: { label: 'Create a token', url: 'https://dash.cloudflare.com/profile/api-tokens' },
                fields: [{ key: 'token', label: 'API token', isSecret: true }],
                entry: (v) => ({ type: 'http', url: 'https://mcp.cloudflare.com/mcp', headers: bearer(v.token) }),
            },
        ],
    },
    {
        id: 'github', name: 'GitHub', vendor: 'GitHub', category: 'Code',
        about: 'Repositories, code scanning, Dependabot and secret alerts.',
        reads: 'Code, issues and security alerts', changes: 'Nothing, unless you allow it',
        docs: 'https://github.com/github/github-mcp-server',
        ways: [
            {
                id: 'token', label: 'Access token',
                steps: ['Create a fine-grained token for the repositories agents may see.', 'Give it read access to contents, code scanning, Dependabot and secret scanning alerts.'],
                link: { label: 'Create a token', url: 'https://github.com/settings/personal-access-tokens/new' },
                fields: [{ key: 'token', label: 'Access token', placeholder: 'github_pat_…', isSecret: true }],
                canWrite: 'Let agents make changes, such as opening issues and pull requests',
                entry: (v, write) => ({
                    type: 'http', url: write ? 'https://api.githubcopilot.com/mcp/' : 'https://api.githubcopilot.com/mcp/readonly',
                    headers: { ...bearer(v.token), 'X-MCP-Toolsets': 'default,code_security,dependabot,secret_protection,security_advisories' },
                }),
            },
        ],
    },
    {
        id: 'greynoise', name: 'GreyNoise', vendor: 'GreyNoise', category: 'Threat intelligence',
        about: 'Whether an IP address scans the whole internet or is after you.',
        reads: 'IP reputation, tags, exploited vulnerabilities', changes: 'Nothing',
        docs: 'https://docs.greynoise.io/docs/mcp-server',
        ways: [
            {
                id: 'token', label: 'API key', steps: ['Copy the API key from your GreyNoise account. Its plan has to include MCP access.'], link: { label: 'Open GreyNoise', url: 'https://viz.greynoise.io' },
                fields: [{ key: 'token', label: 'API key', isSecret: true }],
                entry: (v) => ({ type: 'http', url: 'https://mcp.greynoise.io/mcp', headers: bearer(v.token) }),
            },
        ],
    },
    {
        id: 'wiz', name: 'Wiz', vendor: 'Wiz', category: 'Cloud security',
        about: 'Cloud issues, attack paths and inventory, as your Wiz account sees them.',
        reads: 'What your Wiz account may see', changes: 'Nothing',
        docs: 'https://docs.wiz.io',
        ways: [
            {
                id: 'browser', label: 'Sign in', steps: ['A Wiz administrator turns on the remote MCP server in the tenant’s AI settings.', 'Your browser opens at Wiz. Sign in there.'],
                // Without the permission to create findings, which it offers as well.
                fields: [], signIn: 'app', entry: () => ({ type: 'http', url: 'https://mcp.app.wiz.io/', oauth: { scopes: 'read:all offline_access' } }),
            },
        ],
    },
    {
        id: 'crowdstrike', name: 'CrowdStrike Falcon', vendor: 'CrowdStrike', category: 'Endpoint security',
        about: 'Detections, incidents, hosts and threat intelligence from Falcon.',
        reads: 'What your Falcon role or API client may see', changes: 'What your Falcon role allows; nothing with the API client',
        docs: 'https://docs.crowdstrike.com/r/en-US/pclqa2q2/tefc5682',
        ways: [
            {
                id: 'browser', label: 'Sign in',
                steps: ['A Falcon administrator creates an MCP client in the Falcon console, with the return address below.', 'Enter its client ID here. Your browser then opens at CrowdStrike.'],
                fields: [cloudField, { key: 'clientId', label: 'Client ID' }, { key: 'clientSecret', label: 'Client secret', isSecret: true, isOptional: true }],
                showsReturnAddress: true, signIn: 'app',
                entry: (v) => ({ type: 'http', url: falcon(v).mcp, oauth: { clientId: v.clientId.trim(), ...(v.clientSecret?.trim() && { clientSecret: v.clientSecret.trim() }) } }),
            },
            {
                id: 'client', label: 'API client',
                steps: ['In Falcon, create an API client with read scopes for what agents need.', 'CrowdStrike’s own tool runs on this computer, read-only. CrowdStrike only maintains it now, and builds new features for the sign-in version.'],
                fields: [cloudField, { key: 'clientId', label: 'Client ID' }, { key: 'clientSecret', label: 'Client secret', isSecret: true }],
                needs: 'uvx',
                entry: (v) => ({
                    command: 'uvx', args: ['--python', '3.13', 'falcon-mcp==0.20.2'], startTimeout: DOWNLOAD_S,
                    env: { FALCON_CLIENT_ID: v.clientId.trim(), FALCON_CLIENT_SECRET: v.clientSecret.trim(), FALCON_BASE_URL: falcon(v).api, FALCON_MCP_READ_ONLY: 'true' },
                }),
            },
        ],
    },
    {
        id: 'okta', name: 'Okta', vendor: 'Okta', category: 'Identity',
        about: 'Users, groups, apps, policies and sign-in logs.',
        reads: 'What the permissions below cover', changes: 'Nothing, unless you add “manage” permissions',
        docs: 'https://github.com/okta/okta-mcp-server',
        ways: [
            {
                id: 'browser', label: 'Sign in',
                steps: ['An Okta administrator creates a native app with the Device Authorization grant and the permissions below.', 'Okta’s own tool runs on this computer and opens your browser to sign in.'],
                fields: [
                    { key: 'org', label: 'Okta address', placeholder: 'https://acme.okta.com' },
                    { key: 'clientId', label: 'Client ID' },
                    { key: 'scopes', label: 'Permissions', initial: 'okta.users.read okta.groups.read okta.apps.read okta.policies.read okta.logs.read' },
                ],
                needs: 'uvx', signIn: 'own',
                entry: (v) => ({
                    command: 'uvx', args: ['--python', '3.13', 'okta-mcp-server==1.1.10'], startTimeout: 300,
                    env: { OKTA_ORG_URL: withScheme(v.org), OKTA_CLIENT_ID: v.clientId.trim(), OKTA_SCOPES: v.scopes.trim() },
                }),
            },
        ],
    },
];

export function withScheme(address: string): string {
    const a = address.trim().replace(/\/+$/, '');
    return /^https?:\/\//i.test(a) ? a : `https://${a}`;
}

export const startValues = (way: Way): Values => Object.fromEntries(way.fields.map((f) => [f.key, f.initial ?? '']));
export const isFilled = (way: Way, v: Values): boolean => way.fields.every((f) => f.isOptional || !!v[f.key]?.trim());
