import { mount } from 'svelte';
import App from './App.svelte';
import './app.css';
import { startTheme } from './lib/theme';

// The user's theme, before anything is drawn.
startTheme();

// A POP window is see-through outside its picture's rounded corners (app.css).
if (['pop', 'overlay'].includes(new URLSearchParams(location.search).get('view') ?? '')) document.documentElement.classList.add('pop-view');

const target = document.getElementById('app');
if (!target) throw new Error('missing #app element');

export default mount(App, { target });
