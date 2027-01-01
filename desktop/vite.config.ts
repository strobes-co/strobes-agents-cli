import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
    plugins: [react()],
    clearScreen: false,
    server: { port: 1420, strictPort: true, watch: { ignored: ['**/src-tauri/**'] } },
    css: { preprocessorOptions: { scss: { quietDeps: true, loadPaths: ['node_modules'] } } },
    build: { target: 'es2022', chunkSizeWarningLimit: 2000 },
    test: { include: ['src/**/*.test.ts'] },
});
