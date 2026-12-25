// The `Intl` that the polyfill of `Temporal` sees in an app, whose engine has
// none: an app's clock is in UTC, and offsets such as +09:00 need no table of
// zones, while names of zones and formats of languages do, and throw.

/** The names of UTC. */
const UTC = /^(?:utc|gmt|etc\/utc|etc\/gmt)$/i;

class DateTimeFormat {
  constructor(_locales, options) {
    const zone = options?.timeZone;
    if (zone !== undefined && !UTC.test(zone)) {
      throw new RangeError(`an Oleaph app knows no time zone ${zone}: give its offset, as +09:00`);
    }
  }

  resolvedOptions() {
    return { locale: "en-US", calendar: "iso8601", numberingSystem: "latn", timeZone: "UTC" };
  }

  format() {
    throw new RangeError("an Oleaph app has no Intl to format dates with: use toString()");
  }
}

for (const name of ["formatToParts", "formatRange", "formatRangeToParts"]) {
  DateTimeFormat.prototype[name] = DateTimeFormat.prototype.format;
}

export const Intl = { DateTimeFormat };
