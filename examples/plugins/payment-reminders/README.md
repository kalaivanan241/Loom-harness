# Payment reminders

The plugin the [tutorial](../../../docs/plugins/tutorial.md) builds. It
sets a sales invoice's due date from your payment terms when it's saved
without one, and every morning emails customers about overdue, unpaid
invoices, at most once a week per invoice, keeping a record of each
reminder. It needs the [shop](../../shop/README.md) app's DocTypes and
the site's outgoing email (`email` in `site_config.json`).
