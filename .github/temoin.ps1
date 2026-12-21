# Fenêtre Windows ordinaire, avec un bouton au même endroit que le premier du ruban :
# son délai est celui de la machine et de l'outil de mesure eux-mêmes.
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$form = New-Object Windows.Forms.Form
$form.Text = 'Liasse'
$button = New-Object Windows.Forms.Panel
$button.SetBounds(10, 50, 60, 60)
$button.BackColor = 'White'
$button.Add_MouseEnter({ $button.BackColor = 'LightBlue'; $button.Update() })
$button.Add_MouseLeave({ $button.BackColor = 'White'; $button.Update() })
$form.Controls.Add($button)
[Windows.Forms.Application]::Run($form)
