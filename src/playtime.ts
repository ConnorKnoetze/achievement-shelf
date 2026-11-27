/** "35 min", "2.5 h", "140 h". */
export function formatDuration(minutes: number): string {
  if (minutes < 60) return `${minutes} min`;
  const hours = minutes / 60;
  const shown = hours < 10 ? Math.round(hours * 10) / 10 : Math.round(hours);
  return `${shown.toLocaleString()} h`;
}

/** "35 min played", "2.5 h played", "140 h played". */
export const formatPlaytime = (minutes: number) => `${formatDuration(minutes)} played`;
