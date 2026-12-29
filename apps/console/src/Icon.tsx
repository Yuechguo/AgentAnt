const paths = {
  download: 'M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4',
  mail: 'M3 5h18v14H3z M3 6l9 7 9-7',
  chat: 'M5 3h11a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H8l-5 4V5a2 2 0 0 1 2-2z M7 7h7M7 10h4 M10 18h6l5 3V9',
  inbox: 'M3 13l3-9h12l3 9v7H3z M3 13h5l2 3h4l2-3h5',
  globe: 'M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM2 12h20M12 2c-6 5-6 15 0 20 6-5 6-15 0-20Z',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0ZM15 15l6 6',
  clock: 'M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM12 6v6l4 2',
  refresh: 'M20 10a8 8 0 0 0-14-3L4 9m0-5v5h5 M4 14a8 8 0 0 0 14 3l2-2m0 5v-5h-5',
  send: 'M21 3 3 10l8 3 3 8 7-18z M11 13 21 3',
  lock: 'M5 10h14v11H5z M8 10V7a4 4 0 0 1 8 0v3 M12 14v3',
}

export function Icon({ name }: { name: keyof typeof paths }) {
  return <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none"
    stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
    <path d={paths[name]} />
  </svg>
}
