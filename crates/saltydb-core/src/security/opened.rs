//! What leads to the administrators: the groups whose members write
//! `}ClientGroups`, and so make themselves what they like.

use super::*;

impl Principal {
    /// Whether an ordinary member of a group writes the memberships, which
    /// makes an administrator of whoever is in the group. (Asked about each
    /// group once: of every cell of the memberships that is written or
    /// shown.) Not of the administrators' own groups, which are known by
    /// their names.
    pub fn makes_administrators(&self, model: &Model, group: ElementId) -> bool {
        if let Some(opens) = self.openers.borrow().get(&group) {
            return *opens;
        }
        let opens = model.dimension(GROUPS).is_ok_and(|groups| {
            let named =
                |id| [ADMIN, DATA_ADMIN, SECURITY_ADMIN].iter().any(|g| names_equal(groups.element_name(id), g));
            groups.element(group).is_some() && !named(group) && {
                let one = Principal::new(String::new(), vec![groups.element_name(group).to_string()], false);
                one.beside(self).cube_level(model, CLIENT_GROUPS).can_write()
            }
        });
        self.openers.borrow_mut().insert(group, opens);
        opens
    }

    /// Whether any group's members do.
    pub fn any_makes_administrators(&self, model: &Model) -> bool {
        if model.security_cubes_hidden || model.cube(CUBE_SECURITY).is_err() {
            return false;
        }
        let groups = model.dimension(GROUPS).ok().and_then(|d| d.default_hierarchy());
        groups.is_some_and(|h| h.members().any(|g| self.makes_administrators(model, g)))
    }

    /// The right a cell of a security cube gives, as it is stored or as a
    /// rule gives it.
    pub fn right_at(&self, model: &Model, cube: &Cube, cell: &[ElementId]) -> Level {
        self.routed(|| right_text(model, cube, cell)).map_or(Level::None, |text| Level::parse(&text))
    }
}
