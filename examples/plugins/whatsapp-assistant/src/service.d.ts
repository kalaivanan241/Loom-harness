// messaging.whatsapp@1: what this plugin offers other plugins and
// workflows. Add "messaging.whatsapp@1" to requires (or optional) and
// "service:messaging.whatsapp" to permissions, then:
//
//   const wa = ctx.use("messaging.whatsapp");
//   if (await wa.windowOpen(customer.mobile_no)) await wa.sendText(customer.mobile_no, "Your order shipped.");
//   else await wa.sendTemplate(customer.mobile_no, "order_shipped", { parameters: [order.id] });

export interface SentMessage {
  /** WhatsApp's id for the message. */
  id: string;
  /** The WA Conversation it was recorded in. */
  conversation: string;
}

export interface WhatsAppService {
  /**
   * Send a text message. WhatsApp only allows free-form messages within 24
   * hours of the customer's last message: outside that window this throws
   * (code "OutsideWindow") and flags the conversation for a template.
   */
  sendText(to: string, text: string): Promise<SentMessage>;
  /** Send an approved template message; allowed at any time. */
  sendTemplate(to: string, template: string, options?: { language?: string; parameters?: string[] }): Promise<SentMessage>;
  /** Whether a free-form message can be sent to this number now. */
  windowOpen(to: string): Promise<boolean>;
}
