/** A reminder typed in one line: when, then what. */
export interface ParsedReminder {
  title: string;
  /** Seconds since 1970. */
  atUnix: number;
}

const UNIT_SECONDS: Record<string, number> = { s: 1, m: 60, h: 3600, d: 86400 };

/**
 * "20m leche", "2h llamar", "19:30 llamar a mamá", "mañana 9:00 stand-up".
 * A clock time already past today means tomorrow. `null` if no time or no
 * title can be read.
 */
export function parseReminder(input: string, now: Date): ParsedReminder | null {
  const text = input.trim().replace(/\s+/g, " ");
  const nowUnix = Math.floor(now.getTime() / 1000);
  const relative = /^(\d{1,4})\s?([smhd])\s+(.+)$/i.exec(text);
  if (relative) {
    return { title: relative[3], atUnix: nowUnix + Number(relative[1]) * UNIT_SECONDS[relative[2].toLowerCase()] };
  }
  const clock = /^(?:(mañana|manana|tomorrow)\s+)?(\d{1,2}):(\d{2})\s+(.+)$/i.exec(text);
  if (clock) {
    const hour = Number(clock[2]);
    const minute = Number(clock[3]);
    if (hour > 23 || minute > 59) return null;
    const at = new Date(now);
    at.setHours(hour, minute, 0, 0);
    if (clock[1]) at.setDate(at.getDate() + 1);
    else if (at.getTime() <= now.getTime()) at.setDate(at.getDate() + 1);
    return { title: clock[4], atUnix: Math.floor(at.getTime() / 1000) };
  }
  return null;
}
