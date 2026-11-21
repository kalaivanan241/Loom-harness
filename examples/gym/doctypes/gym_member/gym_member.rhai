// Members need a plan while active; the plan end date follows from it.
fn validate(doc) {
    if doc.status == "Active" && (doc.plan == () || doc.plan == "") {
        throw("An active member needs a membership plan");
    }
}

fn before_save(doc) {
    if doc.plan != () && doc.plan != "" && doc.joined_on != () && doc.joined_on != "" {
        let months = loom_db_get_value("Gym Plan", doc.plan, "duration_months");
        if months == () || months < 1 { months = 1; }
        doc.plan_expires_on = loom_add_months(doc.joined_on, months);
    }
    doc
}
