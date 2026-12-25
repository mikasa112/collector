<script setup lang="ts">
/** 统一线条图标：24×24 视口，描边绘制，颜色跟随 currentColor。 */
defineProps<{ name: string; size?: number }>()
const PATHS: Record<string, string[]> = {
  overview: ['M3 3h7v9H3z', 'M14 3h7v5h-7z', 'M14 12h7v9h-7z', 'M3 16h7v5H3z'],
  monitor: ['M22 12h-4l-3 9L9 3l-3 9H2'],
  control: [
    'M12 2v4',
    'M12 18v4',
    'M4.93 4.93l2.83 2.83',
    'M16.24 16.24l2.83 2.83',
    'M2 12h4',
    'M18 12h4',
    'M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6',
  ],
  status: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18', 'M12 7v5l3 3'],
  tariff: ['M12 2v20', 'M17 5H9.5a3.5 3.5 0 0 0 0 7h5a3.5 3.5 0 0 1 0 7H6'],
  curves: ['M3 3v18h18', 'M7 15l4-6 4 3 5-7'],
  commands: ['M22 2L11 13', 'M22 2l-7 20-4-9-9-4z'],
  events: [
    'M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9',
    'M13.73 21a2 2 0 0 1-3.46 0',
  ],
  log: ['M8 6h13', 'M8 12h13', 'M8 18h13', 'M3 6h.01', 'M3 12h.01', 'M3 18h.01'],
  alarms: [
    'M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z',
    'M12 9v4',
    'M12 17h.01',
  ],
  data: [
    'M12 3c4.97 0 9 1.34 9 3s-4.03 3-9 3s-9-1.34-9-3s4.03-3 9-3',
    'M21 12c0 1.66-4 3-9 3s-9-1.34-9-3',
    'M3 6v12c0 1.66 4 3 9 3s9-1.34 9-3V6',
  ],
  fields: ['M16 3l4 4-4 4', 'M20 7H4', 'M8 21l-4-4 4-4', 'M4 17h16'],
  scripts: ['M16 18l6-6-6-6', 'M8 6l-6 6 6 6'],
  settings: [
    'M4 21v-7',
    'M4 10V3',
    'M12 21v-9',
    'M12 8V3',
    'M20 21v-5',
    'M20 12V3',
    'M1 14h6',
    'M9 8h6',
    'M17 16h6',
  ],
  system: [
    'M2 3h20v6H2z',
    'M2 15h20v6H2z',
    'M6 6h.01',
    'M6 18h.01',
  ],
  network: [
    'M5 12.55a11 11 0 0 1 14.08 0',
    'M1.42 9a16 16 0 0 1 21.16 0',
    'M8.53 16.11a6 6 0 0 1 6.95 0',
    'M12 20h.01',
  ],
  project: [
    'M3 21h18',
    'M5 21V7l8-4v18',
    'M19 21V11l-6-4',
    'M9 9h.01',
    'M9 13h.01',
    'M9 17h.01',
  ],
  users: [
    'M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2',
    'M9 3a4 4 0 1 0 0 8a4 4 0 1 0 0-8',
    'M23 21v-2a4 4 0 0 0-3-3.87',
    'M16 3.13a4 4 0 0 1 0 7.75',
  ],
  search: ['M11 3a8 8 0 1 0 0 16a8 8 0 1 0 0-16', 'M21 21l-4.35-4.35'],
  chevron: ['M9 18l6-6-6-6'],
  menu: ['M3 12h18', 'M3 6h18', 'M3 18h18'],
  collapse: ['M11 17l-5-5 5-5', 'M18 17l-5-5 5-5'],
  expand: ['M13 17l5-5-5-5', 'M6 17l5-5-5-5'],
  logout: [
    'M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4',
    'M16 17l5-5-5-5',
    'M21 12H9',
  ],
  refresh: [
    'M23 4v6h-6',
    'M1 20v-6h6',
    'M3.51 9a9 9 0 0 1 14.85-3.36L23 10',
    'M1 14l4.64 4.36A9 9 0 0 0 20.49 15',
  ],
  power: ['M18.36 6.64a9 9 0 1 1-12.73 0', 'M12 2v10'],
  battery: ['M2 7h16v10H2z', 'M22 11v2', 'M6 10v4', 'M10 10v4'],
  device: ['M4 4h16v12H4z', 'M8 20h8', 'M12 16v4'],
  units: ['M3 3h7v7H3z', 'M14 3h7v7h-7z', 'M14 14h7v7h-7z', 'M3 14h7v7H3z'],
}
</script>

<template>
  <svg
    class="nav-svg"
    :width="size ?? 18"
    :height="size ?? 18"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="1.8"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path v-for="d in PATHS[name] ?? []" :key="d" :d="d" />
  </svg>
</template>
