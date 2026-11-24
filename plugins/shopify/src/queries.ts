// The Admin GraphQL documents this plugin sends (API version 2026-10). Each
// query stays well under Shopify's cost limit of 1,000 points.

const VARIANT = `
fragment Variant on ProductVariant {
  id
  title
  sku
  barcode
  price
  updatedAt
  product { id title status }
  inventoryItem {
    id
    tracked
    inventoryLevel(locationId: $location) {
      quantities(names: ["available", "on_hand", "committed"]) { name quantity }
    }
  }
}`;

const ORDER = `
fragment Order on Order {
  id
  name
  processedAt
  updatedAt
  cancelledAt
  cancelReason
  closed
  displayFinancialStatus
  displayFulfillmentStatus
  email
  phone
  note
  tags
  currentTotalPriceSet { shopMoney { amount currencyCode } }
  customer { displayName email }
  shippingAddress { name address1 address2 city province zip country phone }
  lineItems(first: 30) {
    nodes {
      id
      title
      sku
      currentQuantity
      unfulfilledQuantity
      variant { id }
      originalUnitPriceSet { shopMoney { amount } }
    }
  }
  fulfillments(first: 10) {
    id
    status
    createdAt
    trackingInfo(first: 1) { company number url }
  }
}`;

export const SHOP = `
query Shop {
  shop { name myshopifyDomain currencyCode }
  location { id name }
}`;

export const VARIANTS = `
query Variants($cursor: String, $query: String, $location: ID!) {
  productVariants(first: 100, after: $cursor, query: $query, sortKey: ID) {
    pageInfo { hasNextPage endCursor }
    nodes { ...Variant }
  }
}
${VARIANT}`;

export const VARIANT_BY_ID = `
query OneVariant($id: ID!, $location: ID!) {
  productVariant(id: $id) { ...Variant }
}
${VARIANT}`;

export const ORDERS = `
query Orders($cursor: String, $query: String) {
  orders(first: 10, after: $cursor, query: $query, sortKey: UPDATED_AT) {
    pageInfo { hasNextPage endCursor }
    nodes { ...Order }
  }
}
${ORDER}`;

export const ORDER_BY_ID = `
query OneOrder($id: ID!) {
  order(id: $id) { ...Order }
}
${ORDER}`;

export const FULFILLMENT_ORDERS = `
query FulfillmentOrders($id: ID!) {
  order(id: $id) {
    fulfillmentOrders(first: 20) {
      nodes {
        id
        status
        supportedActions { action }
        assignedLocation { location { id } }
      }
    }
  }
}`;

export const FULFILL = `
mutation Fulfill($fulfillment: FulfillmentInput!) {
  fulfillmentCreate(fulfillment: $fulfillment) {
    fulfillment { id status }
    userErrors { field message }
  }
}`;

export const UPDATE_TRACKING = `
mutation Tracking($id: ID!, $tracking: FulfillmentTrackingInput!, $notify: Boolean) {
  fulfillmentTrackingInfoUpdate(fulfillmentId: $id, trackingInfoInput: $tracking, notifyCustomer: $notify) {
    fulfillment { id status }
    userErrors { field message }
  }
}`;

export const CANCEL_FULFILLMENT = `
mutation CancelFulfillment($id: ID!) {
  fulfillmentCancel(id: $id) {
    fulfillment { id status }
    userErrors { field message }
  }
}`;

export const MARK_PAID = `
mutation MarkPaid($id: ID!) {
  orderMarkAsPaid(input: { id: $id }) {
    order { id }
    userErrors { field message }
  }
}`;

export const CLOSE = `
mutation Close($id: ID!) {
  orderClose(input: { id: $id }) {
    order { id }
    userErrors { field message }
  }
}`;

export const OPEN = `
mutation Open($id: ID!) {
  orderOpen(input: { id: $id }) {
    order { id }
    userErrors { field message }
  }
}`;

export const UPDATE_ORDER = `
mutation UpdateOrder($input: OrderInput!) {
  orderUpdate(input: $input) {
    order { id }
    userErrors { field message }
  }
}`;

export const CANCEL_ORDER = `
mutation Cancel($id: ID!, $reason: OrderCancelReason!, $restock: Boolean!, $notify: Boolean, $refundMethod: OrderCancelRefundMethodInput, $note: String) {
  orderCancel(orderId: $id, reason: $reason, restock: $restock, notifyCustomer: $notify, refundMethod: $refundMethod, staffNote: $note) {
    job { id done }
    orderCancelUserErrors { field message code }
  }
}`;

export const INVENTORY_LEVEL = `
query Level($item: ID!, $location: ID!) {
  inventoryItem(id: $item) {
    id
    tracked
    inventoryLevel(locationId: $location) {
      quantities(names: ["available"]) { name quantity }
    }
  }
}`;

export const ADJUST = `
mutation Adjust($input: InventoryAdjustQuantitiesInput!, $key: String!) {
  inventoryAdjustQuantities(input: $input) @idempotent(key: $key) {
    inventoryAdjustmentGroup { changes { name delta } }
    userErrors { field message code }
  }
}`;
