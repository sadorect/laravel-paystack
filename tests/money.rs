//! Tests for the money type.

use laravel_paystack::{Currency, Money, MoneyError};

#[test]
fn major_units_convert_to_subunits() {
    assert_eq!(Money::major(500, Currency::Ngn).unwrap().subunits(), 50_000);
    assert_eq!(
        Money::major(500, Currency::Ngn).unwrap(),
        Money::subunit(50_000, Currency::Ngn)
    );
}

#[test]
fn decimal_text_parses_without_floating_point() {
    let parse = |text| Money::parse_major(text, Currency::Ghs);

    assert_eq!(parse("1250.5").unwrap().subunits(), 125_050);
    assert_eq!(parse("1250.05").unwrap().subunits(), 125_005);
    assert_eq!(parse("0.10").unwrap().subunits(), 10);
    assert_eq!(parse("19.99").unwrap().subunits(), 1_999);
    assert_eq!(parse("7").unwrap().subunits(), 700);
}

#[test]
fn ambiguous_or_invalid_text_is_rejected() {
    for text in [
        "", ".", "1.", ".5", "1.234", "-5", "+5", "1,000", "1e3", " 1", "NaN", "1.2.3", "١٢",
    ] {
        assert_eq!(
            Money::parse_major(text, Currency::Ngn),
            Err(MoneyError::InvalidAmount),
            "{text:?}"
        );
    }
}

#[test]
fn overflow_is_an_error_not_a_wrap() {
    assert_eq!(Money::major(u64::MAX, Currency::Usd), Err(MoneyError::Overflow));
    assert_eq!(
        Money::parse_major("184467440737095517", Currency::Usd),
        Err(MoneyError::Overflow)
    );
    assert_eq!(
        Money::subunit(u64::MAX, Currency::Usd).checked_add(Money::subunit(1, Currency::Usd)),
        Err(MoneyError::Overflow)
    );
}

#[test]
fn currencies_cant_be_mixed() {
    let naira = Money::major(10, Currency::Ngn).unwrap();
    let rand = Money::major(10, Currency::Zar).unwrap();

    assert_ne!(naira, rand);
    assert_eq!(
        naira.checked_add(rand),
        Err(MoneyError::CurrencyMismatch(Currency::Ngn, Currency::Zar))
    );
    assert!(naira.checked_sub(rand).is_err());
}

#[test]
fn subtraction_below_zero_is_none() {
    let small = Money::subunit(1, Currency::Kes);
    let large = Money::subunit(2, Currency::Kes);

    assert_eq!(small.checked_sub(large), Ok(None));
    assert_eq!(large.checked_sub(small), Ok(Some(small)));
}

#[test]
fn money_displays_and_parses_round_trip() {
    let amount = Money::subunit(125_005, Currency::Ngn);

    assert_eq!(amount.to_string(), "NGN 1250.05");
    assert_eq!(amount.to_string().parse::<Money>(), Ok(amount));
    assert_eq!("usd 3.50".parse::<Money>(), Ok(Money::subunit(350, Currency::Usd)));
    assert_eq!("XYZ 1.00".parse::<Money>(), Err(MoneyError::UnsupportedCurrency));
}

#[test]
fn currencies_serialize_as_paystack_codes() {
    assert_eq!(serde_json::to_string(&Currency::Ngn).unwrap(), "\"NGN\"");
    assert_eq!(serde_json::from_str::<Currency>("\"KES\"").unwrap(), Currency::Kes);
}
