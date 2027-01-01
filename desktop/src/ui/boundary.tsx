/** Keeps an unexpected error to the part of the window it happened in. */

import React from 'react';
import { Button } from './kit';

interface Props {
    /** A new value starts over: another page, another panel. */
    of: string;
    children: React.ReactNode;
}

class Boundary extends React.Component<Props, { error: Error | null; of: string }> {
    state = { error: null as Error | null, of: this.props.of };

    static getDerivedStateFromError(error: Error) {
        return { error };
    }

    static getDerivedStateFromProps(props: Props, state: { of: string }) {
        return props.of === state.of ? null : { error: null, of: props.of };
    }

    render() {
        if (!this.state.error) return this.props.children;
        return (
            <div className="empty" role="alert">
                <h2>This part ran into a problem</h2>
                <p>Tasks keep running. Try again, or go somewhere else and come back.</p>
                <code>{String(this.state.error.message).slice(0, 300)}</code>
                <Button look="line" onClick={() => this.setState({ error: null })}>Try again</Button>
            </div>
        );
    }
}

export default Boundary;
