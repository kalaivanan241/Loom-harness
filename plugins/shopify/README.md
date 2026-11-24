# Shopify

Your Shopify store's orders, shipments and stock in Loom. Staff ship
orders with tracking, mark them paid, close, reopen or cancel them, edit
notes and tags, and correct stock, from a **Shopify** page in the desk.
Every change goes to Shopify first, through its Admin GraphQL API (version
2026-10), and Loom keeps a synced copy.

## What it does

- **Orders.** Orders sync with their items, payment and fulfilment status,
  customer, shipping address, note and tags. The first sync goes back 60
  days (a setting). After that, every 10 minutes Loom asks for the orders
  that changed. Webhooks make changes arrive at once.
- **Shipping.** *Ship* fulfils everything left on an order, with carrier,
  tracking number and link, and can email the customer. Items at two
  locations become two shipments. A shipment's tracking can be changed
  later, and a shipment can be cancelled.
- **Order status.** Mark as paid, close, reopen, cancel (reason, restock,
  refund to the original payment method, email the customer, staff note),
  and replace the note and tags.
- **Stock.** Every variant's available, on hand and committed quantities at
  one location (the store's primary location unless you choose another).
  All stock syncs every hour, and webhooks update it in between.
  - *Change* adjusts what's available (received, damaged, a stock count…)
    or sets it to a number.
  - Shopify checks the quantity being changed from, so a sale at the same
    moment is never overwritten.
  - A variant under the low-stock threshold (5) is marked *Low*, and the
    **Shopify Manager** role is told when one gets there.
- **The assistant.** Three tools for the in-app assistant and the MCP
  server:
  - `shopify__find_orders`: an order's status, items and tracking;
  - `shopify__stock`: what's left of a product;
  - `shopify__low_stock`: everything running low.
- **Records.** *SHOPIFY Order*, *SHOPIFY Shipment* and *SHOPIFY Variant*
  are ordinary DocTypes. They have list views, filters, reports and
  permissions, but are read-only in the desk: changes go through Shopify.

## Set it up

### 1. Create the app in Shopify

Use either kind of app.

**An app from the Dev Dashboard** (recommended; required for new apps):
1. In the [Dev Dashboard](https://dev.shopify.com), create an app in the
   same organization as your store.
2. Give it the access scopes below, and install it on the store.
3. Copy its **Client ID** and **Client secret**. Loom gets an access token
   with the client credentials grant and renews it every day.

**A custom app created in the Shopify admin** (older stores): give it the
same scopes and copy its **Admin API access token**.

Access scopes:

| Scope | For |
|---|---|
| `read_orders`, `write_orders` | Orders, mark as paid, close, reopen, cancel, note and tags |
| `read_merchant_managed_fulfillment_orders`, `write_merchant_managed_fulfillment_orders` | Shipping and tracking |
| `read_products`, `read_inventory`, `write_inventory`, `read_locations` | Stock |
| `read_customers` | The customer's name and email on orders |

Customer names, emails and addresses are *protected customer data*. In the
app's settings, request access to them (name, email, address, phone). If
you don't, Shopify refuses the order sync and the Store tab shows its
message.

### 2. Install and connect

1. In Loom, open **Plugins → Available → Shopify → Install**. Review the
   changeset, run its tests, approve and apply it.
2. On the plugin's page (**Plugins → Shopify**), open **Settings** and set
   **Store** to `your-store.myshopify.com`. Add the **Client ID** too if
   you use a Dev Dashboard app.
3. Under **Secrets**, set `client_secret`, or `admin_api_token` for a
   custom app.
4. Give your staff the **Shopify Manager** role.
5. Open the **Shopify** page (`/app/p/shopify/store`), go to **Store** and
   click **Sync now**. This checks the connection at once and imports
   orders and stock in the background. The scheduled syncs start after
   this first one.

### 3. Webhooks (optional, for changes in seconds instead of minutes)

Subscribe these topics to `https://<your Loom site>/api/public/shopify/webhooks`:
`orders/create`, `orders/updated`, `orders/cancelled`, `orders/delete`,
`fulfillments/create`, `fulfillments/update`, `products/update`,
`products/delete`, `inventory_levels/update`.

Shopify signs each delivery with the app's client secret, which the plugin
already has. If you add webhooks in the Shopify admin under *Settings →
Notifications → Webhooks*, they're signed with the key shown there
instead: set it as the `webhook_secret` secret. Unsigned or wrongly
signed deliveries are refused. Shopify's repeats are recognised by their
webhook ID and ignored. Each delivery only queues a sync of what changed,
so Loom answers within Shopify's five-second limit.

## Permissions it asks for

| Permission | Why |
|---|---|
| `http:*.myshopify.com` | Your store's Admin API. The plugin only calls the store in its settings. |
| `api:public:/webhooks` | Shopify's webhooks. Each one is checked against its signature. |
| `api:auth:/status`, `/sync`, `/orders/:id/…`, `/shipments/:id/…`, `/variants/:id/…` | The Shopify page's actions, run as the person using it. Only Shopify Managers and System Managers can read the records, so nobody else reaches Shopify. |
| `secret:admin_api_token`, `secret:client_secret`, `secret:webhook_secret` | The credentials above. They never appear in logs or errors. |
| `doc:read/write` on SHOPIFY Order, Shipment and Variant | Its own records. |
| `notify:inapp` | Low stock alerts. |
| `ui:page`, `ui:read:…` | The Shopify page. |

## Limits

- One location's stock. Choose it with the **Location** setting.
- An order's first 30 items and 10 shipments are synced.
- Refunds, returns, editing an order's items, and creating products or
  orders are done in Shopify. Their effects (totals, statuses, stock)
  sync back.
- The Admin API version is a setting. Shopify supports each version for a
  year; change it when Shopify asks you to.

## Tests

`loom plugin test` runs `tests/*.test.ts` with Shopify's API mocked
(`t.mockHttp`). They cover:
- connecting with either kind of app;
- syncing orders, shipments and stock, page by page and incrementally;
- signed and unsigned webhooks, repeats and every topic;
- shipping across locations, tracking, cancelling;
- every order action and Shopify's refusals;
- stock changes, including a sale at the same moment;
- low stock alerts;
- the assistant's tools;
- that people without the role never reach Shopify.

`frontend/e2e/shopify.spec.ts` checks the page in Chromium.
