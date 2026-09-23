use crate::app::Language;

pub fn tr(language: Language, english: &'static str) -> &'static str {
    if let Some(text) = settings_text(language, english) {
        return text;
    }
    match language {
        Language::English => return english,
        Language::French => match english {
            "Settings" => "Paramètres",
            "Preferences" => "Préférences",
            "Provider" => "Fournisseur",
            "Models" => "Modèles",
            "Presets" => "Préréglages",
            "Appearance" => "Apparence",
            "Memory" => "Mémoire",
            "Recall" => "Rappel",
            "Keybinds" => "Raccourcis",
            "Search" => "Recherche",
            "Changelog" => "Journal des modifications",
            "Language" => "Langue",
            "New chat" => "Nouvelle discussion",
            "New chat on startup" => "Nouvelle discussion au démarrage",
            "New chat suggestions" => "Suggestions de nouvelle discussion",
            "On" => "Activé",
            "Off" => "Désactivé",
            "Ready" => "Prêt",
            "Reasoning" => "Raisonnement",
            "You" => "Vous",
            "Conversations" => "Conversations",
            "What would you like to explore today?" => "Que souhaitez-vous explorer aujourd’hui ?",
            _ => english,
        },
        Language::German => match english {
            "Settings" => "Einstellungen",
            "Preferences" => "Präferenzen",
            "Provider" => "Anbieter",
            "Models" => "Modelle",
            "Presets" => "Vorlagen",
            "Appearance" => "Darstellung",
            "Memory" => "Gedächtnis",
            "Recall" => "Erinnerung",
            "Keybinds" => "Tastenbelegung",
            "Search" => "Suche",
            "Changelog" => "Änderungsprotokoll",
            "Language" => "Sprache",
            "New chat" => "Neuer Chat",
            "New chat on startup" => "Neuer Chat beim Start",
            "New chat suggestions" => "Vorschläge für neue Chats",
            "On" => "Ein",
            "Off" => "Aus",
            "Ready" => "Bereit",
            "Reasoning" => "Überlegung",
            "You" => "Du",
            "Conversations" => "Unterhaltungen",
            "What would you like to explore today?" => "Was möchtest du heute erkunden?",
            _ => english,
        },
        Language::Russian => match english {
            "Settings" => "Настройки",
            "Preferences" => "Предпочтения",
            "Provider" => "Провайдер",
            "Models" => "Модели",
            "Presets" => "Шаблоны",
            "Appearance" => "Оформление",
            "Memory" => "Память",
            "Recall" => "Воспоминания",
            "Keybinds" => "Клавиши",
            "Search" => "Поиск",
            "Changelog" => "Журнал изменений",
            "Language" => "Язык",
            "New chat" => "Новый чат",
            "New chat on startup" => "Новый чат при запуске",
            "New chat suggestions" => "Подсказки для нового чата",
            "On" => "Вкл",
            "Off" => "Выкл",
            "Ready" => "Готово",
            "Reasoning" => "Рассуждение",
            "You" => "Вы",
            "Conversations" => "Диалоги",
            "What would you like to explore today?" => "Что вы хотите изучить сегодня?",
            _ => english,
        },
        Language::Chinese => match english {
            "Settings" => "设置",
            "Preferences" => "偏好设置",
            "Provider" => "服务商",
            "Models" => "模型",
            "Presets" => "预设",
            "Appearance" => "外观",
            "Memory" => "记忆",
            "Recall" => "回忆",
            "Keybinds" => "快捷键",
            "Search" => "搜索",
            "Changelog" => "更新日志",
            "Language" => "语言",
            "New chat" => "新对话",
            "New chat on startup" => "启动时新建对话",
            "New chat suggestions" => "新对话建议",
            "On" => "开启",
            "Off" => "关闭",
            "Ready" => "就绪",
            "Reasoning" => "推理",
            "You" => "你",
            "Conversations" => "对话",
            "What would you like to explore today?" => "今天想探索什么？",
            _ => english,
        },
        Language::Hungarian => match english {
            "Settings" => "Beállítások",
            "Preferences" => "Beállítások",
            "Provider" => "Szolgáltató",
            "Models" => "Modellek",
            "Presets" => "Profilok",
            "Appearance" => "Megjelenés",
            "Memory" => "Memória",
            "Recall" => "Felidézés",
            "Keybinds" => "Billentyűk",
            "Search" => "Keresés",
            "Changelog" => "Változásnapló",
            "Language" => "Nyelv",
            "New chat" => "Új beszélgetés",
            "New chat on startup" => "Új beszélgetés indításkor",
            "New chat suggestions" => "Újbeszélgetés-javaslatok",
            "On" => "Be",
            "Off" => "Ki",
            "Ready" => "Kész",
            "Reasoning" => "Érvelés",
            "You" => "Te",
            "Conversations" => "Beszélgetések",
            "What would you like to explore today?" => "Mit szeretnél ma felfedezni?",
            _ => english,
        },
    }
}

fn settings_text(language: Language, english: &str) -> Option<&'static str> {
    Some(match (language, english) {
        (Language::French, "Theme") => "Thème",
        (Language::French, "Conversation layout") => "Disposition",
        (Language::French, "Cost currency") => "Devise",
        (Language::French, "Animations") => "Animations",
        (Language::French, "Icon style") => "Style d’icônes",
        (Language::French, "Sidebar width") => "Largeur latérale",
        (Language::French, "Transparent") => "Transparent",
        (Language::French, "Show message costs") => "Afficher les coûts",
        (Language::French, "Chat layout") => "Disposition du chat",
        (Language::French, "Message info") => "Infos du message",
        (Language::French, "You left") => "Vous à gauche",
        (Language::French, "You right") => "Vous à droite",
        (Language::French, "Chat and Work labels") => "Étiquettes Chat/Work",
        (Language::French, "Recents and Older") => "Récents et anciens",
        (Language::German, "Theme") => "Thema",
        (Language::German, "Conversation layout") => "Chat-Anordnung",
        (Language::German, "Cost currency") => "Kostenwährung",
        (Language::German, "Animations") => "Animationen",
        (Language::German, "Icon style") => "Symbolstil",
        (Language::German, "Sidebar width") => "Seitenleistenbreite",
        (Language::German, "Transparent") => "Transparent",
        (Language::German, "Show message costs") => "Nachrichtenkosten",
        (Language::German, "Chat layout") => "Chat-Anordnung",
        (Language::German, "Message info") => "Nachrichteninfos",
        (Language::German, "You left") => "Du links",
        (Language::German, "You right") => "Du rechts",
        (Language::German, "Chat and Work labels") => "Chat/Work-Kennzeichen",
        (Language::German, "Recents and Older") => "Neuere und ältere",
        (Language::Russian, "Theme") => "Тема",
        (Language::Russian, "Conversation layout") => "Расположение",
        (Language::Russian, "Cost currency") => "Валюта",
        (Language::Russian, "Animations") => "Анимации",
        (Language::Russian, "Icon style") => "Стиль значков",
        (Language::Russian, "Sidebar width") => "Ширина панели",
        (Language::Russian, "Transparent") => "Прозрачный",
        (Language::Russian, "Show message costs") => "Показывать стоимость",
        (Language::Russian, "Chat layout") => "Расположение сообщений",
        (Language::Russian, "Message info") => "Сведения о сообщении",
        (Language::Russian, "You left") => "Вы слева",
        (Language::Russian, "You right") => "Вы справа",
        (Language::Russian, "Chat and Work labels") => "Метки Chat и Work",
        (Language::Russian, "Recents and Older") => "Недавние и старые",
        (Language::Chinese, "Theme") => "主题",
        (Language::Chinese, "Conversation layout") => "对话布局",
        (Language::Chinese, "Cost currency") => "计价货币",
        (Language::Chinese, "Animations") => "动画",
        (Language::Chinese, "Icon style") => "图标样式",
        (Language::Chinese, "Sidebar width") => "侧栏宽度",
        (Language::Chinese, "Transparent") => "透明",
        (Language::Chinese, "Show message costs") => "显示消息费用",
        (Language::Chinese, "Chat layout") => "聊天布局",
        (Language::Chinese, "Message info") => "消息信息",
        (Language::Chinese, "You left") => "你的消息靠左",
        (Language::Chinese, "You right") => "你的消息靠右",
        (Language::Chinese, "Chat and Work labels") => "聊天与工作标签",
        (Language::Chinese, "Recents and Older") => "最近与更早",
        (Language::Hungarian, "Theme") => "Téma",
        (Language::Hungarian, "Conversation layout") => "Beszélgetés-elrendezés",
        (Language::Hungarian, "Cost currency") => "Költség pénzneme",
        (Language::Hungarian, "Animations") => "Animációk",
        (Language::Hungarian, "Icon style") => "Ikonstílus",
        (Language::Hungarian, "Sidebar width") => "Oldalsáv szélessége",
        (Language::Hungarian, "Transparent") => "Átlátszó",
        (Language::Hungarian, "Show message costs") => "Üzenetköltségek",
        (Language::Hungarian, "Chat layout") => "Csevegés elrendezése",
        (Language::Hungarian, "Message info") => "Üzenet adatai",
        (Language::Hungarian, "You left") => "Saját üzenet balra",
        (Language::Hungarian, "You right") => "Saját üzenet jobbra",
        (Language::Hungarian, "Chat and Work labels") => "Chat és Work címkék",
        (Language::Hungarian, "Recents and Older") => "Újabb és régebbi",
        _ => return None,
    })
}

pub fn notification(language: Language, text: &str) -> String {
    let replacements: &[(&str, &str)] = match language {
        Language::English => return text.to_owned(),
        Language::French => &[
            ("Response stopped", "Réponse arrêtée"),
            ("Theme saved", "Thème enregistré"),
            ("Selected text copied", "Texte sélectionné copié"),
            ("Preset applied", "Préréglage appliqué"),
            ("Attachment added", "Pièce jointe ajoutée"),
            ("Conversation deleted", "Conversation supprimée"),
            ("Edit cancelled", "Modification annulée"),
            (
                "Reasoning is unavailable for this model",
                "Le raisonnement n’est pas disponible pour ce modèle",
            ),
        ],
        Language::German => &[
            ("Response stopped", "Antwort gestoppt"),
            ("Theme saved", "Thema gespeichert"),
            ("Selected text copied", "Ausgewählter Text kopiert"),
            ("Preset applied", "Vorlage angewendet"),
            ("Attachment added", "Anhang hinzugefügt"),
            ("Conversation deleted", "Unterhaltung gelöscht"),
            ("Edit cancelled", "Bearbeitung abgebrochen"),
            (
                "Reasoning is unavailable for this model",
                "Überlegung ist für dieses Modell nicht verfügbar",
            ),
        ],
        Language::Russian => &[
            ("Response stopped", "Ответ остановлен"),
            ("Theme saved", "Тема сохранена"),
            ("Selected text copied", "Выбранный текст скопирован"),
            ("Preset applied", "Шаблон применён"),
            ("Attachment added", "Вложение добавлено"),
            ("Conversation deleted", "Диалог удалён"),
            ("Edit cancelled", "Изменение отменено"),
            (
                "Reasoning is unavailable for this model",
                "Рассуждение недоступно для этой модели",
            ),
        ],
        Language::Chinese => &[
            ("Response stopped", "回答已停止"),
            ("Theme saved", "主题已保存"),
            ("Selected text copied", "所选文本已复制"),
            ("Preset applied", "预设已应用"),
            ("Attachment added", "附件已添加"),
            ("Conversation deleted", "对话已删除"),
            ("Edit cancelled", "编辑已取消"),
            (
                "Reasoning is unavailable for this model",
                "此模型不支持推理",
            ),
        ],
        Language::Hungarian => &[
            ("Response stopped", "Válasz leállítva"),
            ("Theme saved", "Téma mentve"),
            ("Selected text copied", "Kijelölt szöveg másolva"),
            ("Preset applied", "Profil alkalmazva"),
            ("Attachment added", "Melléklet hozzáadva"),
            ("Conversation deleted", "Beszélgetés törölve"),
            ("Edit cancelled", "Szerkesztés megszakítva"),
            (
                "Reasoning is unavailable for this model",
                "Az érvelés ennél a modellnél nem érhető el",
            ),
        ],
    };
    replacements
        .iter()
        .find_map(|(source, translated)| (*source == text).then(|| (*translated).to_owned()))
        .unwrap_or_else(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_supported_language_translates_core_interface_text() {
        for language in Language::ALL.into_iter().skip(1) {
            assert_ne!(tr(language, "Settings"), "Settings");
            assert_ne!(tr(language, "New chat"), "New chat");
            assert_ne!(tr(language, "Ready"), "Ready");
            assert_ne!(tr(language, "Changelog"), "Changelog");
        }
    }

    #[test]
    fn common_notifications_follow_the_selected_language() {
        assert_eq!(
            notification(Language::Hungarian, "Theme saved"),
            "Téma mentve"
        );
        assert_eq!(
            notification(Language::Chinese, "Response stopped"),
            "回答已停止"
        );
    }
}
