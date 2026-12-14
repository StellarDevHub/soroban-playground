// Jest transformer that loads raw `.sql` migration files as their exact text
// content (so `require('./V00x__....up.sql')` returns the SQL body as a string).
module.exports = {
  process(src) {
    return { code: 'module.exports = ' + JSON.stringify(src) };
  },
};
