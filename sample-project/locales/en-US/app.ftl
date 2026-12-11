#### Sample Fluent Editor project — welcome catalog

## The brand name is never translated.
-brand-name = Aurora

# Shown as the main heading on the home screen.
welcome-title = Welcome to { -brand-name }

# { $userName } is the signed-in user's display name.
welcome-user = Welcome back, { $userName }!

# Plural-aware message: keep the [one] and *[other] variants.
inbox-count = { $count ->
    [one] You have one new message
   *[other] You have { $count } new messages
}

settings-title =
    .title = Settings
    .accesskey = S

# A longer, multi-line description.
about-text =
    Aurora is a sample application used to demonstrate
    Fluent Editor with real .ftl catalogs.

goodbye = Goodbye, { $userName }! See you soon.
