import React from 'react';
import { LandingPage } from '../pages/landing';
import { DownloadPage } from '../pages/download';
import { ChangelogPage } from '../pages/changelog';
import { DuoPage } from '../pages/duo';

function currentPath(): string {
  if (typeof window === 'undefined') return '/';
  const path = window.location.pathname.replace(/\/+$/, '');
  return path === '' ? '/' : path;
}

export function App() {
  const path = currentPath();

  if (path === '/download') {
    return <DownloadPage />;
  }
  if (path === '/changelog') {
    return <ChangelogPage />;
  }
  if (path === '/duo') {
    return <DuoPage />;
  }
  return <LandingPage />;
}

export default App;
